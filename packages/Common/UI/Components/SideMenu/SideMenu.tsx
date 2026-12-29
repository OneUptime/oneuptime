import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useContext,
  useId,
  useRef,
  useState,
  useEffect,
} from "react";
import PageTrailEndContext from "../Page/PageTrailEnd";
import {
  getCrumbTitle,
  getCrumbTitleEnglish,
  getRecordCrumbName,
} from "../Page/RecordNameInTrail";
import {
  fitSideMenuCard,
  getSideMenuFadeClassName,
  revealCurrentSideMenuEntry,
  SIDE_MENU_SCROLL_PADDING_CLASS_NAME,
  SideMenuHiddenEdges,
} from "./SideMenuScroll";
import {
  getDrawnLanguage,
  getMenuWordsBreakClassName,
  SIDE_MENU_LONG_WORDS,
} from "./SideMenuEntryState";
import HyphenatedWords from "../HyphenatedWords/HyphenatedWords";
import useSideMenuHiddenEdges from "./UseSideMenuHiddenEdges";
import Icon from "../Icon/Icon";
import Tooltip from "../Tooltip/Tooltip";
import IconProp from "../../../Types/Icon/IconProp";
import useSideMenuCollapsed from "./useSideMenuCollapsed";
import useComponentOutsideClick from "../../Types/UseComponentOutsideClick";
import Navigation from "../../Utils/Navigation";
import useTranslateValue from "../../Utils/Translation";
import SideMenuItem from "./SideMenuItem";
import SideMenuSection, {
  ComponentProps as SideMenuSectionElementProps,
} from "./SideMenuSection";
import {
  entriesInMenuChildren,
  getSideMenuFoldMemoryKey,
  MenuEntryRoutes,
  MenuRoute,
  routesInMenuChildren,
  routesOfMenuEntry,
  sectionsHoldingCurrentPage,
} from "./SideMenuSectionState";
import SideMenuRowListContext, {
  getRowListRoute,
  isRowListLink,
} from "./SideMenuRowPage";
import CountModelSideMenuItem from "./CountModelSideMenuItem";
import Route from "../../../Types/API/Route";
import Link from "../../../Types/Link";
import { BadgeType } from "../Badge/Badge";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Query from "../../../Types/BaseDatabase/Query";
import { RequestOptions } from "../../Utils/ModelAPI/ModelAPI";

export interface SideMenuItemProps {
  link: Link;
  // Use a different route for selection when the link target also changes query state.
  activeRoute?: Link["to"] | undefined;
  // Additional routes (such as preserved tab deep links) that also light this entry.
  activeRoutes?: Array<Link["to"]> | undefined;
  showAlert?: boolean;
  showWarning?: boolean;
  badge?: number;
  badgeType?: BadgeType;
  // What the badge's count means, for a screen reader, in the reader's language (SideMenuItem).
  badgeLabel?: string | undefined;
  icon?: IconProp;
  className?: string;
  groupLabel?: string | undefined;
  subtitle?: string | undefined;
  subItemLink?: Link | undefined;
  subItemIcon?: IconProp;
  // For CountModelSideMenuItem support
  modelType?: { new (): BaseModel };
  countQuery?: Query<any>;
  requestOptions?: RequestOptions;
  onCountFetchInit?: () => void;
  /*
   * How close together two counts may come while the records it counts
   * change (CountModelSideMenuItem): the live rows' pace unless the menu
   * asks for a calmer one, as the Monitors menu does (#12671).
   */
  countMinIntervalInMs?: number | undefined;
}

export interface SideMenuSectionProps {
  // In English, looked up where it is drawn - unless isTitleTranslated says otherwise.
  title: string;
  // The title is in the reader's words already (SideMenuSection's isTitleTranslated).
  isTitleTranslated?: boolean | undefined;
  items: SideMenuItemProps[];
  icon?: IconProp;
  defaultCollapsed?: boolean;
  collapsible?: boolean;
}

export interface ComponentProps {
  sections?: SideMenuSectionProps[];
  items?: SideMenuItemProps[];
  className?: string;
  header?: ReactElement;
  footer?: ReactElement;
  /*
   * When set (in English, looked up once here), shows a compact inline filter
   * box above the menu entries that live-filters across folded sections,
   * auto-expanding matching sections and restoring collapsed state on clear.
   */
  filterPlaceholder?: string | undefined;
  // Keep children support for backward compatibility
  children?: ReactElement | Array<ReactElement>;
}

type MapSectionFunction = (
  section: ReactElement<SideMenuSectionElementProps>,
) => ReactElement;

/*
 * Rebuilds a menu's hand-written children with every <SideMenuSection> passed
 * through `mapSection`, in menu order. It looks inside fragments, because a
 * section shown only in some editions is written as
 * `{cond ? <SideMenuSection .../> : <></>}`, and leaves everything else as
 * it is.
 */
function mapSectionElements(
  children: ReactElement | Array<ReactElement>,
  mapSection: MapSectionFunction,
): Array<ReactElement> {
  const elements: Array<ReactElement> = Array.isArray(children)
    ? children
    : [children];

  return elements.map((child: ReactElement): ReactElement => {
    if (!React.isValidElement(child)) {
      return child;
    }

    if (child.type === SideMenuSection) {
      return mapSection(child as ReactElement<SideMenuSectionElementProps>);
    }

    if (child.type === React.Fragment) {
      const fragmentChildren: ReactElement | Array<ReactElement> | undefined = (
        child.props as { children?: ReactElement | Array<ReactElement> }
      ).children;

      if (!fragmentChildren) {
        return child;
      }

      return React.cloneElement(
        child,
        {},
        ...mapSectionElements(fragmentChildren, mapSection),
      );
    }

    return child;
  });
}

/*
 * The hand-written form gets the same "this section holds the page you are
 * on" answer the `sections` array gets, so a section that starts collapsed
 * (an Advanced section, say) still opens on its own pages. Before, only the
 * array form computed it; written as JSX, which is how every resource's own
 * menu is written, a collapsed section stayed shut on its own pages.
 *
 * A section that is given `isActive` explicitly keeps it.
 *
 * The current path goes with the answer: an entry an Enterprise component
 * draws is not in the JSX the route scan reads, so the section works that
 * one out from its rows once they are in the DOM (SideMenuSection). A
 * section given `isActive` explicitly gets neither.
 */
function withActiveSections(
  children: ReactElement | Array<ReactElement>,
  currentPath: string,
  foldMemoryKey: string,
): Array<ReactElement> {
  const sectionRoutes: Array<Array<MenuRoute>> = [];

  mapSectionElements(
    children,
    (section: ReactElement<SideMenuSectionElementProps>): ReactElement => {
      sectionRoutes.push(routesInMenuChildren(section.props.children));
      return section;
    },
  );

  const holdsCurrentPage: Array<boolean> =
    sectionsHoldingCurrentPage(sectionRoutes);
  let sectionIndex: number = 0;

  return mapSectionElements(
    children,
    (section: ReactElement<SideMenuSectionElementProps>): ReactElement => {
      const isActive: boolean = Boolean(holdsCurrentPage[sectionIndex]);
      sectionIndex++;

      if (section.props.isActive !== undefined) {
        return section.props.foldMemoryKey !== undefined
          ? section
          : React.cloneElement(section, { foldMemoryKey });
      }

      return React.cloneElement(section, {
        isActive,
        currentPath,
        foldMemoryKey: section.props.foldMemoryKey ?? foldMemoryKey,
      });
    },
  );
}

const SideMenu: FunctionComponent<ComponentProps> = (props: ComponentProps) => {
  const { translateString, language } = useTranslateValue();
  /*
   * The menu's name, which a screen reader says as it lists the page's
   * landmarks: what it holds, the pages of the section the page is in
   * (#7963). It was "Main navigation", which named a project's Settings
   * menu as the product's main navigation, while the bar along the top that
   * moves between products had no name. That bar is the main menu now
   * (NavBar), and no name holds the landmark's own word, navigation, which
   * a screen reader says after it (WAI-ARIA's landmark naming).
   */
  const menuName: string =
    translateString("Pages in this section") || "Pages in this section";
  // The Page's last breadcrumb, for a page none of the entries read here is for.
  const pageTrailEnd: Link | null = useContext(PageTrailEndContext);
  const [isMobile, setIsMobile] = useState<boolean>(false);
  const [isMobileMenuVisible, setIsMobileMenuVisible] =
    useState<boolean>(false);
  const [filterQuery, setFilterQuery] = useState<string>("");
  const filterInputRef: RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  // The lists that scroll: the desktop menu's, and the phone menu's when open.
  const desktopListRef: RefObject<HTMLElement> = useRef<HTMLElement>(null);
  // The desktop menu's card, fitted to end above the window's bottom edge.
  const desktopCardRef: RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const mobileListRef: RefObject<HTMLElement> = useRef<HTMLElement>(null);
  const mobileMenuId: string = `side-menu-${useId()}`;
  const desktopContentId: string = `side-menu-content-${useId()}`;
  const collapseToggleRef: RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);
  const shouldRestoreToggleFocusRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const { isCollapsed, toggleCollapsed } = useSideMenuCollapsed();
  const handleToggleCollapsed: () => void = (): void => {
    shouldRestoreToggleFocusRef.current =
      document.activeElement === collapseToggleRef.current;
    toggleCollapsed();
  };
  const currentPath: string = Navigation.getCurrentPath().toString();

  /*
   * The list the page is one row of - a node's page under Nodes - when no
   * entry of the menu is for the page itself (SideMenuRowPage). Its entry
   * is lit for the page, and names it on the phone's button.
   */
  const menuEntries: Array<MenuEntryRoutes> = [
    ...(props.sections || []).flatMap(
      (section: SideMenuSectionProps): Array<SideMenuItemProps> => {
        return section.items;
      },
    ),
    ...(props.items || []),
    ...(props.children ? entriesInMenuChildren(props.children) : []),
  ];
  const rowList: Route | null = getRowListRoute(menuEntries) || null;

  /*
   * Which menu this is, for the folds its reader chose by hand (#6816): the
   * address of its first entry, with the ids taken out, so every record's
   * own menu of one kind shares one memory.
   */
  const firstEntry: MenuEntryRoutes | undefined = menuEntries[0];
  const foldMemoryKey: string = getSideMenuFoldMemoryKey({
    firstRoute:
      firstEntry?.link?.to ||
      (firstEntry ? routesOfMenuEntry(firstEntry)[0] : undefined),
    sectionTitles: (props.sections || []).map(
      (section: SideMenuSectionProps): string => {
        return section.title;
      },
    ),
  });

  // Whether an entry is lit: for the page itself, or holding it as a row.
  const isEntryLit: (entry: {
    link?: Link | undefined;
    activeRoute?: Link["to"] | undefined;
    activeRoutes?: Array<Link["to"]> | undefined;
  }) => boolean = (entry: {
    link?: Link | undefined;
    activeRoute?: Link["to"] | undefined;
    activeRoutes?: Array<Link["to"]> | undefined;
  }): boolean => {
    const matchRoute: Link["to"] | undefined =
      entry.activeRoute || entry.link?.to;

    return Boolean(
      entry.link &&
        ((matchRoute && Navigation.isOnThisPage(matchRoute)) ||
          entry.activeRoutes?.some((route: Link["to"]): boolean => {
            return Navigation.isOnThisPage(route);
          }) ||
          isRowListLink(entry.link, rowList)),
    );
  };

  // Use the existing outside click hook for mobile menu
  const {
    ref: mobileMenuRef,
    isComponentVisible: isMobileMenuOpen,
    setIsComponentVisible: setIsMobileMenuOpen,
  } = useComponentOutsideClick(false);

  // Sync local state with hook state
  useEffect(() => {
    setIsMobileMenuVisible(isMobileMenuOpen);
  }, [isMobileMenuOpen]);

  /*
   * The edges of each list with entries behind them, which fade out
   * (SideMenuScroll): the desktop menu's, and the phone menu's while open.
   */
  const desktopList: {
    hiddenEdges: SideMenuHiddenEdges;
    onScroll: () => void;
  } = useSideMenuHiddenEdges(desktopListRef, !isMobile);
  const mobileList: {
    hiddenEdges: SideMenuHiddenEdges;
    onScroll: () => void;
  } = useSideMenuHiddenEdges(mobileListRef, isMobile && isMobileMenuVisible);

  // Check if we're on mobile
  useEffect(() => {
    const checkMobile: () => void = (): void => {
      setIsMobile(window.innerWidth < 768); // md breakpoint
    };

    checkMobile();
    window.addEventListener("resize", checkMobile);

    return () => {
      window.removeEventListener("resize", checkMobile);
    };
  }, []);

  /*
   * Keep keyboard focus on the collapse/expand control across state changes:
   * the button swaps between the expanded header bar and the collapsed rail,
   * so without restoring focus a keyboard user toggling the sidebar would
   * lose focus to document.body.
   */
  useEffect(() => {
    if (!shouldRestoreToggleFocusRef.current) {
      return;
    }

    shouldRestoreToggleFocusRef.current = false;
    collapseToggleRef.current?.focus();
  }, [isCollapsed]);

  // Close mobile menu when clicking on a menu item
  /*
   * Following a link closes the phone menu; opening or closing a section
   * must not. The handler sits on the whole list, so a tap on a section's
   * header used to close the menu too: a folded section (Advanced, or a
   * product's Settings) could never be opened on a phone, and its pages were
   * out of reach from the menu.
   */
  const handleMenuItemClick: (event: React.MouseEvent<HTMLElement>) => void = (
    event: React.MouseEvent<HTMLElement>,
  ): void => {
    const target: EventTarget | null = event.target;

    if (!(target instanceof Element) || !target.closest("a")) {
      return;
    }

    if (isMobile && isMobileMenuVisible) {
      setIsMobileMenuOpen(false);
    }
  };

  /*
   * Walks the JSX children of a `<SideMenu>` written in the hand-rolled form
   * and returns whichever entry points at the current page.
   *
   * It matches on the shape of the props rather than on component identity —
   * an element with a `link` is a menu entry, an element with a `title` and
   * children is a section — so it keeps working for the components built on
   * top of SideMenuItem, and simply finds nothing for anything else (a
   * fragment, a comment, a caller's own wrapper div) rather than throwing.
   */
  type ActiveMenuItem = {
    sectionTitle?: string;
    /*
     * The section's title is in the reader's words already
     * (SideMenuSection's isTitleTranslated).
     */
    isSectionTitleTranslated?: boolean;
    /*
     * The entry's link, whose title is drawn as the entry draws it: looked
     * up when English, as given when it is a record's name or in the
     * reader's words already (getCrumbTitle, #8225).
     */
    itemLink?: Link;
    icon?: IconProp;
  };

  // The section an entry is found in, as its element says it.
  type ActiveMenuSection = {
    title: string;
    isTitleTranslated?: boolean | undefined;
  };

  type FindActiveInChildrenFunction = (
    children: ReactElement | Array<ReactElement> | undefined,
    section?: ActiveMenuSection | undefined,
  ) => ActiveMenuItem;

  const findActiveInChildren: FindActiveInChildrenFunction = (
    children: ReactElement | Array<ReactElement> | undefined,
    section?: ActiveMenuSection | undefined,
  ): ActiveMenuItem => {
    if (!children) {
      return {};
    }

    for (const child of React.Children.toArray(children)) {
      if (!React.isValidElement(child)) {
        continue;
      }

      const childProps: {
        link?: Link | undefined;
        activeRoute?: Link["to"] | undefined;
        activeRoutes?: Array<Link["to"]> | undefined;
        icon?: IconProp | undefined;
        title?: string | undefined;
        isTitleTranslated?: boolean | undefined;
        children?: ReactElement | Array<ReactElement> | undefined;
      } = child.props as {
        link?: Link | undefined;
        activeRoute?: Link["to"] | undefined;
        activeRoutes?: Array<Link["to"]> | undefined;
        icon?: IconProp | undefined;
        title?: string | undefined;
        isTitleTranslated?: boolean | undefined;
        children?: ReactElement | Array<ReactElement> | undefined;
      };

      /*
       * `activeRoute` first, matching the two loops above: an entry whose link
       * carries query state points somewhere the current URL never equals, and
       * declares the route that decides selection separately. An entry whose
       * list holds the page as one of its rows is lit too (isEntryLit).
       */
      if (childProps.link && isEntryLit(childProps)) {
        const result: ActiveMenuItem = { itemLink: childProps.link };

        if (section) {
          result.sectionTitle = section.title;
          result.isSectionTitleTranslated = Boolean(section.isTitleTranslated);
        }
        if (childProps.icon) {
          result.icon = childProps.icon;
        }

        return result;
      }

      if (childProps.children) {
        const nested: ActiveMenuItem = findActiveInChildren(
          childProps.children,
          childProps.title
            ? {
                title: childProps.title,
                isTitleTranslated: childProps.isTitleTranslated,
              }
            : section,
        );

        if (nested.itemLink) {
          return nested;
        }
      }
    }

    return {};
  };

  // Function to find the active menu item and section - much simpler now!
  const findActiveMenuItem: () => ActiveMenuItem = (): ActiveMenuItem => {
    // Check sections first
    if (props.sections) {
      for (const section of props.sections) {
        for (const item of section.items) {
          if (isEntryLit(item)) {
            const result: ActiveMenuItem = {
              sectionTitle: section.title,
              isSectionTitleTranslated: Boolean(section.isTitleTranslated),
              itemLink: item.link,
            };
            if (item.icon) {
              result.icon = item.icon;
            }
            return result;
          }
        }
      }
    }

    // Check direct items
    if (props.items) {
      for (const item of props.items) {
        if (isEntryLit(item)) {
          const result: ActiveMenuItem = {
            itemLink: item.link,
          };
          if (item.icon) {
            result.icon = item.icon;
          }
          return result;
        }
      }
    }

    /*
     * ...and finally the hand-written JSX form.
     *
     * Roughly half the menus in the product are written as
     * `<SideMenu><SideMenuSection>…<SideMenuItem/>…` rather than as a
     * `sections` array — including every resource View menu. Neither loop
     * above can see those, so on a phone all of them labelled their toggle
     * with the fallback word "Navigation" instead of the page the user is
     * actually on. The summary is the ONLY thing naming the current page
     * while the menu is closed, which is most of the time on a phone.
     *
     * This reads the same two props off the elements the caller wrote, so it
     * covers SideMenuItem, CountModelSideMenuItem and the per-feature items
     * built on top of them (RecommendationsSideMenuItem) without knowing
     * anything about their types.
     */
    return findActiveInChildren(props.children);
  };

  const activeItem: ActiveMenuItem = findActiveMenuItem();
  /*
   * Looked up once, as the menu draws them (#8225): English here, a title
   * in the reader's words already - and an entry's record name - as given.
   */
  const translatedSectionTitle: string | undefined =
    activeItem.isSectionTitleTranslated
      ? activeItem.sectionTitle
      : translateString(activeItem.sectionTitle);
  const translatedItemTitle: string | undefined = activeItem.itemLink
    ? getCrumbTitle(activeItem.itemLink, translateString)
    : undefined;
  /*
   * "Section / Page" names where the reader is - except when the page is
   * named like its section (a monitor's Overview, under Overview), which
   * read "Overview / Overview".
   */
  const isPageNamedLikeSection: boolean = Boolean(
    translatedSectionTitle &&
      translatedItemTitle &&
      translatedSectionTitle.trim().toLocaleLowerCase() ===
        translatedItemTitle.trim().toLocaleLowerCase(),
  );
  /*
   * An entry the menu cannot read (an Enterprise plugin's own component) or
   * a page it does not list: named by the page's trail, as its breadcrumbs
   * end, rather than "Navigation", which says nothing of where the reader is.
   */
  const pageTrailEndTitle: string | undefined = pageTrailEnd
    ? getRecordCrumbName(pageTrailEnd) ||
      getCrumbTitle(pageTrailEnd, translateString)
    : undefined;
  // The section named before the page, when the summary names one.
  const summarySection: string | undefined =
    translatedSectionTitle && translatedItemTitle && !isPageNamedLikeSection
      ? translatedSectionTitle
      : undefined;
  const summaryPage: string =
    translatedItemTitle ||
    pageTrailEndTitle ||
    translateString("Navigation") ||
    "Navigation";
  /*
   * The English the page's name was drawn from, to tell its language by. A
   * title in the reader's words already (Link.isTitleTranslated) was drawn
   * from none: it is in their language.
   */
  const summaryPageEnglish: string | undefined =
    translatedItemTitle && activeItem.itemLink
      ? getCrumbTitleEnglish(activeItem.itemLink)
      : pageTrailEnd
        ? getRecordCrumbName(pageTrailEnd) || getCrumbTitleEnglish(pageTrailEnd)
        : "Navigation";
  const summarySectionLanguage: string | undefined = getDrawnLanguage({
    english: activeItem.isSectionTitleTranslated
      ? undefined
      : activeItem.sectionTitle,
    drawn: summarySection,
    language: language,
  });
  const summaryPageLanguage: string | undefined = getDrawnLanguage({
    english: summaryPageEnglish,
    drawn: summaryPage,
    language: language,
  });

  // Measuring the lists' hidden edges again, when the menu moves them.
  const measureDesktopEdges: () => void = desktopList.onScroll;
  const measureMobileEdges: () => void = mobileList.onScroll;

  /*
   * The lit entry, in sight inside the menu when a page opens (SideMenuScroll):
   * after the next frame, once a section that holds the page has opened. The
   * list's fades follow at once, not on the scroll event a frame later.
   */
  useEffect(() => {
    if (isMobile || isCollapsed) {
      return;
    }

    let frame: number = window.requestAnimationFrame(() => {
      frame = window.requestAnimationFrame(() => {
        // The page above the menu may have changed: fit, then reveal.
        fitSideMenuCard(desktopCardRef.current);
        revealCurrentSideMenuEntry(desktopListRef.current);
        measureDesktopEdges();
      });
    });

    return () => {
      window.cancelAnimationFrame(frame);
    };
  }, [currentPath, isMobile, isCollapsed, measureDesktopEdges]);

  /*
   * The desktop menu's card ends above the window's bottom edge wherever it
   * is (SideMenuScroll.fitSideMenuCard): under the page's title on a page not
   * yet scrolled, below the app's header once it sticks there. As the page
   * scrolls, the card grows into the room it is given; nothing re-renders.
   * A banner or a title that arrives above it later moves the card down:
   * the page grows then, and the card is fitted again.
   */
  useEffect(() => {
    if (isMobile || isCollapsed) {
      return;
    }

    let frame: number = 0;

    const refit: () => void = (): void => {
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(() => {
        fitSideMenuCard(desktopCardRef.current);
      });
    };

    fitSideMenuCard(desktopCardRef.current);
    window.addEventListener("scroll", refit, { passive: true });
    window.addEventListener("resize", refit);

    // Missing in jsdom and older browsers: scroll and resize still refit.
    const pageSize: ResizeObserver | null =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(refit);
    pageSize?.observe(document.body);

    return () => {
      window.cancelAnimationFrame(frame);
      window.removeEventListener("scroll", refit);
      window.removeEventListener("resize", refit);
      pageSize?.disconnect();
    };
  }, [isMobile, isCollapsed]);

  // ...and in the phone's menu, each time it opens.
  useEffect(() => {
    if (!isMobile || !isMobileMenuVisible) {
      return;
    }

    const frame: number = window.requestAnimationFrame(() => {
      revealCurrentSideMenuEntry(mobileListRef.current);
      measureMobileEdges();
    });

    return () => {
      window.cancelAnimationFrame(frame);
    };
  }, [isMobile, isMobileMenuVisible, measureMobileEdges]);

  const normalizedFilterQuery: string = filterQuery.trim().toLowerCase();
  const isFiltering: boolean =
    Boolean(props.filterPlaceholder) && normalizedFilterQuery.length > 0;
  const translatedFilterPlaceholder: string = props.filterPlaceholder
    ? translateString(props.filterPlaceholder) || props.filterPlaceholder
    : "";
  const filterAriaLabel: string = translatedFilterPlaceholder
    .replace(/[…]+$|\.{3}$/, "")
    .trim();

  const matchesFilterItem: (item: SideMenuItemProps) => boolean = (
    item: SideMenuItemProps,
  ): boolean => {
    const candidates: Array<string | undefined> = [
      item.link.title,
      item.link.isTitleTranslated
        ? undefined
        : translateString(item.link.title),
      item.subtitle,
      item.subtitle ? translateString(item.subtitle) : undefined,
      item.groupLabel,
      item.groupLabel ? translateString(item.groupLabel) : undefined,
      item.subItemLink?.title,
    ];

    return candidates.some((candidate: string | undefined): boolean => {
      return Boolean(
        candidate && candidate.toLowerCase().includes(normalizedFilterQuery),
      );
    });
  };

  const renderFilterInput: (
    trailingAction?: ReactElement,
  ) => ReactElement | null = (
    trailingAction?: ReactElement,
  ): ReactElement | null => {
    if (!props.filterPlaceholder) {
      return null;
    }

    return (
      <div
        className={`flex-shrink-0 border-b border-gray-100 p-2 ${
          trailingAction ? "flex items-center gap-1.5" : ""
        }`}
      >
        <div
          className={`group relative ${trailingAction ? "flex-1 min-w-0" : ""}`}
        >
          <span
            aria-hidden="true"
            className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-3 text-gray-400 transition-colors duration-150 group-focus-within:text-indigo-500"
          >
            <Icon icon={IconProp.Search} className="h-4 w-4" />
          </span>
          <input
            ref={filterInputRef}
            data-unsaved-changes-ignore
            data-testid="side-menu-filter"
            type="text"
            value={filterQuery}
            onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
              setFilterQuery(event.target.value);
            }}
            onKeyDown={(event: React.KeyboardEvent<HTMLInputElement>) => {
              if (event.key === "Escape" && filterQuery) {
                event.preventDefault();
                setFilterQuery("");
              }
            }}
            placeholder={translatedFilterPlaceholder}
            aria-label={filterAriaLabel || translatedFilterPlaceholder}
            autoComplete="off"
            spellCheck={false}
            className={`block w-full rounded-lg border border-gray-200/80 bg-gray-50/70 py-1.5 ps-9 text-sm leading-5 text-gray-900 placeholder-gray-500 transition-all duration-150 hover:border-gray-300 hover:bg-gray-50 focus:border-indigo-500 focus:bg-white focus:outline-none focus:ring-2 focus:ring-indigo-500/20 ${
              filterQuery ? "pe-8" : "pe-3"
            }`}
          />
          {filterQuery ? (
            <button
              type="button"
              data-testid="side-menu-filter-clear"
              aria-label={translateString("Clear filter")}
              title={translateString("Clear filter")}
              onMouseDown={(event: React.MouseEvent<HTMLButtonElement>) => {
                event.preventDefault();
              }}
              onClick={() => {
                setFilterQuery("");
                filterInputRef.current?.focus();
              }}
              className="absolute inset-y-0 end-1.5 my-auto flex h-6 w-6 items-center justify-center rounded-md text-gray-400 transition-colors duration-150 hover:bg-gray-100 hover:text-gray-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
            </button>
          ) : (
            <></>
          )}
        </div>
        {trailingAction}
      </div>
    );
  };

  // Render function for the menu content
  const renderMenuContent: () => ReactElement[] = (): ReactElement[] => {
    const content: ReactElement[] = [];

    // Render sections
    if (props.sections) {
      /*
       * Which sections hold the current page: the one with the entry for it,
       * or, on a page the menu does not list (one API key, a timeline), the
       * one with its nearest ancestor. A section that starts collapsed opens
       * on those pages.
       */
      const holdsCurrentPage: Array<boolean> = sectionsHoldingCurrentPage(
        props.sections.map(
          (section: SideMenuSectionProps): Array<MenuRoute> => {
            return section.items.flatMap(routesOfMenuEntry);
          },
        ),
      );

      props.sections.forEach(
        (section: SideMenuSectionProps, sectionIndex: number) => {
          const translatedSectionTitle: string = section.isTitleTranslated
            ? section.title
            : translateString(section.title) || section.title;
          const sectionTitleMatches: boolean =
            isFiltering &&
            (section.title.toLowerCase().includes(normalizedFilterQuery) ||
              translatedSectionTitle
                .toLowerCase()
                .includes(normalizedFilterQuery));
          const visibleItems: Array<SideMenuItemProps> =
            !isFiltering || sectionTitleMatches
              ? section.items
              : section.items.filter(matchesFilterItem);

          if (isFiltering && visibleItems.length === 0) {
            return;
          }

          // Build section props conditionally to avoid undefined values
          const sectionProps: {
            key: string;
            title: string;
            isTitleTranslated?: boolean;
            icon?: IconProp;
            defaultCollapsed?: boolean;
            collapsible?: boolean;
            isActive: boolean;
            foldMemoryKey: string;
            forceExpanded?: boolean;
          } = {
            key: `section-${sectionIndex}`,
            title: section.title,
            isActive: Boolean(holdsCurrentPage[sectionIndex]),
            foldMemoryKey: foldMemoryKey,
          };

          if (section.isTitleTranslated) {
            sectionProps.isTitleTranslated = true;
          }
          if (section.icon) {
            sectionProps.icon = section.icon;
          }
          if (section.defaultCollapsed !== undefined) {
            sectionProps.defaultCollapsed = section.defaultCollapsed;
          }
          if (section.collapsible !== undefined) {
            sectionProps.collapsible = section.collapsible;
          }
          if (isFiltering) {
            sectionProps.forceExpanded = true;
          }

          content.push(
            <SideMenuSection {...sectionProps}>
              {visibleItems.map(
                (item: SideMenuItemProps, itemIndex: number) => {
                  // If item has modelType, render CountModelSideMenuItem
                  if (item.modelType && item.countQuery) {
                    return (
                      <CountModelSideMenuItem
                        key={`section-${sectionIndex}-count-item-${itemIndex}`}
                        link={item.link}
                        activeRoute={item.activeRoute}
                        activeRoutes={item.activeRoutes}
                        badgeType={item.badgeType}
                        badgeLabel={item.badgeLabel}
                        modelType={item.modelType as any}
                        countQuery={item.countQuery as any}
                        requestOptions={item.requestOptions}
                        icon={item.icon}
                        className={item.className}
                        onCountFetchInit={item.onCountFetchInit}
                        countMinIntervalInMs={item.countMinIntervalInMs}
                      />
                    );
                  }

                  // Otherwise render regular SideMenuItem
                  return (
                    <SideMenuItem
                      key={`section-${sectionIndex}-item-${itemIndex}`}
                      link={item.link}
                      activeRoute={item.activeRoute}
                      activeRoutes={item.activeRoutes}
                      showAlert={item.showAlert}
                      showWarning={item.showWarning}
                      badge={item.badge}
                      badgeType={item.badgeType}
                      badgeLabel={item.badgeLabel}
                      icon={item.icon}
                      className={item.className}
                      groupLabel={item.groupLabel}
                      subtitle={item.subtitle}
                      subItemLink={item.subItemLink}
                      subItemIcon={item.subItemIcon}
                    />
                  );
                },
              )}
            </SideMenuSection>,
          );
        },
      );
    }

    // Render direct items
    if (props.items) {
      const visibleDirectItems: Array<SideMenuItemProps> = isFiltering
        ? props.items.filter(matchesFilterItem)
        : props.items;

      visibleDirectItems.forEach(
        (item: SideMenuItemProps, itemIndex: number) => {
          // If item has modelType, render CountModelSideMenuItem
          if (item.modelType && item.countQuery) {
            content.push(
              <CountModelSideMenuItem
                key={`count-item-${itemIndex}`}
                link={item.link}
                activeRoute={item.activeRoute}
                activeRoutes={item.activeRoutes}
                badgeType={item.badgeType}
                badgeLabel={item.badgeLabel}
                modelType={item.modelType as any}
                countQuery={item.countQuery as any}
                requestOptions={item.requestOptions}
                icon={item.icon}
                className={item.className}
                onCountFetchInit={item.onCountFetchInit}
                countMinIntervalInMs={item.countMinIntervalInMs}
              />,
            );
          } else {
            // Otherwise render regular SideMenuItem
            content.push(
              <SideMenuItem
                key={`item-${itemIndex}`}
                link={item.link}
                activeRoute={item.activeRoute}
                activeRoutes={item.activeRoutes}
                showAlert={item.showAlert}
                showWarning={item.showWarning}
                badge={item.badge}
                badgeType={item.badgeType}
                badgeLabel={item.badgeLabel}
                icon={item.icon}
                className={item.className}
                groupLabel={item.groupLabel}
                subtitle={item.subtitle}
                subItemLink={item.subItemLink}
                subItemIcon={item.subItemIcon}
              />,
            );
          }
        },
      );
    }

    // Support legacy children prop for backward compatibility
    if (props.children) {
      withActiveSections(props.children, currentPath, foldMemoryKey).forEach(
        (child: ReactElement, index: number) => {
          if (React.isValidElement(child)) {
            content.push(React.cloneElement(child, { key: `child-${index}` }));
          }
        },
      );
    }

    if (isFiltering && content.length === 0) {
      content.push(
        <div
          key="side-menu-filter-empty"
          data-testid="side-menu-filter-empty"
          className="px-3 py-6 text-center"
        >
          <p className="text-xs font-medium text-gray-600">
            {translateString("No matching items")}
          </p>
          <button
            type="button"
            onClick={() => {
              setFilterQuery("");
              filterInputRef.current?.focus();
            }}
            className="mt-2 rounded-md px-2 py-1 text-xs font-medium text-indigo-600 transition-colors hover:bg-indigo-50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            {translateString("Clear filter")}
          </button>
        </div>,
      );
    }

    return content;
  };

  // Mobile view
  if (isMobile) {
    return (
      <div className="md:hidden mb-6">
        {/* Mobile toggle button */}
        <button
          type="button"
          onClick={() => {
            setIsMobileMenuOpen(!isMobileMenuVisible);
          }}
          className={`
            w-full flex items-center justify-between
            px-3 py-2.5
            bg-white rounded-xl
            border border-gray-200
            shadow-sm
            transition-all duration-200
            ${isMobileMenuVisible ? "ring-2 ring-indigo-100 border-indigo-200" : "hover:border-gray-300"}
          `}
          /*
           * Named by what it shows, "Navigate to Settings / Roles", and
           * aria-expanded says whether its menu is open. A name of its own
           * ("Open navigation menu") hid where the reader is from a screen
           * reader, and a person speaking the words on the button could
           * not press it.
           */
          aria-expanded={isMobileMenuVisible}
          aria-controls={isMobileMenuVisible ? mobileMenuId : undefined}
          data-testid="mobile-sidemenu-toggle"
        >
          <div className="flex items-center gap-2 min-w-0">
            {activeItem.icon && (
              <div className="flex items-center justify-center w-6 h-6 rounded-md bg-indigo-50 text-indigo-600 flex-shrink-0">
                <Icon icon={activeItem.icon} className="h-3.5 w-3.5" />
              </div>
            )}
            {/*
             * text-start: a <button> centres its text, which set "Navigate
             * to" off-centre above the page's name, the two lines starting
             * at different edges. Both start at the icon's side, in a
             * right-to-left page too.
             */}
            {/*
             * Where the reader is, whole: cut to one line, "Notifications /
             * Notification Settings" lost its last word, and a long name in
             * German or French more. A second line takes the page's name
             * whole when the two do not fit together - the section and the
             * page each keep together while they fit a line - and a word
             * longer than the line is hyphenated in its language
             * (getDrawnLanguage, HyphenatedWords), or else breaks at its
             * edge.
             */}
            <div className="min-w-0 text-start">
              <p className="text-xs text-gray-500 font-medium">
                {translateString("Navigate to")}
              </p>
              <h3 className="text-sm font-semibold text-gray-900 break-words">
                {summarySection ? (
                  <>
                    <span
                      className={`inline-block max-w-full ${getMenuWordsBreakClassName(
                        {
                          text: summarySection,
                          lang: summarySectionLanguage,
                        },
                      )}`}
                      lang={summarySectionLanguage}
                    >
                      <HyphenatedWords
                        text={`${summarySection} /`}
                        lang={summarySectionLanguage}
                        rule={SIDE_MENU_LONG_WORDS}
                      />
                    </span>{" "}
                    <span
                      className={`inline-block max-w-full ${getMenuWordsBreakClassName(
                        {
                          text: summaryPage,
                          lang: summaryPageLanguage,
                        },
                      )}`}
                      lang={summaryPageLanguage}
                    >
                      <HyphenatedWords
                        text={summaryPage}
                        lang={summaryPageLanguage}
                        rule={SIDE_MENU_LONG_WORDS}
                      />
                    </span>
                  </>
                ) : (
                  <span
                    className={getMenuWordsBreakClassName({
                      text: summaryPage,
                      lang: summaryPageLanguage,
                    })}
                    lang={summaryPageLanguage}
                  >
                    <HyphenatedWords
                      text={summaryPage}
                      lang={summaryPageLanguage}
                      rule={SIDE_MENU_LONG_WORDS}
                    />
                  </span>
                )}
              </h3>
            </div>
          </div>
          <div
            className={`
              flex items-center justify-center
              w-6 h-6 rounded-md
              transition-colors duration-150 ease-out motion-reduce:transition-none
              ${isMobileMenuVisible ? "bg-indigo-100 text-indigo-600" : "bg-gray-100 text-gray-500"}
            `}
          >
            <Icon
              icon={isMobileMenuVisible ? IconProp.Close : IconProp.Bars3}
              className="h-3.5 w-3.5"
            />
          </div>
        </button>

        {/* Mobile collapsible menu with overlay */}
        {isMobileMenuVisible && (
          <>
            {/* Backdrop */}
            <div
              className="fixed inset-0 bg-black/20 z-40 ou-animate-fade-in"
              onClick={() => {
                setIsMobileMenuOpen(false);
              }}
            />

            {/* Menu Panel */}
            <div
              ref={mobileMenuRef}
              id={mobileMenuId}
              className={`
                relative z-50
                mt-2
                bg-white rounded-xl
                border border-gray-200
                shadow-xl
                overflow-hidden
                origin-top
                ou-animate-menu-in
              `}
              role="navigation"
              aria-label={menuName}
            >
              {/* Optional Header */}
              {props.header && (
                <div className="px-3 py-2 border-b border-gray-100 bg-gray-50/50">
                  {props.header}
                </div>
              )}

              {/* Optional inline filter */}
              {renderFilterInput()}

              {/*
               * Menu Items. An edge with entries behind it fades out, and
               * the lit entry is brought into sight with the next one
               * peeking past it (SideMenuScroll).
               */}
              {/*
               * The list keeps its tag, which the browser suites and its
               * scroll find it by; role="none" leaves the panel one landmark,
               * its own, rather than a navigation with no name inside a
               * named one.
               */}
              <nav
                role="none"
                ref={mobileListRef}
                className={`p-2 max-h-[60vh] overflow-y-auto ${SIDE_MENU_SCROLL_PADDING_CLASS_NAME} ${getSideMenuFadeClassName(
                  mobileList.hiddenEdges,
                )}`}
                data-hidden-top={mobileList.hiddenEdges.top ? "true" : "false"}
                data-hidden-bottom={
                  mobileList.hiddenEdges.bottom ? "true" : "false"
                }
                onScroll={mobileList.onScroll}
                onClick={handleMenuItemClick}
              >
                <SideMenuRowListContext.Provider value={rowList}>
                  <div className="space-y-0.5">{renderMenuContent()}</div>
                </SideMenuRowListContext.Provider>
              </nav>

              {/* Optional Footer */}
              {props.footer && (
                <div className="px-3 py-2 border-t border-gray-100 bg-gray-50/50">
                  {props.footer}
                </div>
              )}
            </div>
          </>
        )}
      </div>
    );
  }

  const collapseSidebarLabel: string =
    translateString("Collapse sidebar") || "Collapse sidebar";
  const expandSidebarLabel: string =
    translateString("Expand sidebar") || "Expand sidebar";

  // Desktop view
  return (
    <aside
      /*
       * w-56 rather than w-52. Page.tsx lays the menu out beside a
       * `flex-1 min-w-0` content column, so this class is the only thing
       * setting the sidebar's width — and at 208px the longest shipped titles
       * ("Scheduled Maintenance", "Recommendations" beside a badge) were
       * ellipsised on every page that has them. 16px buys those back without
       * taking a visible bite out of the content column.
       *
       * When collapsed (#13493), narrows to w-10 (40px) so wide tables, charts
       * and split-screen windows reclaim nearly the full page width, while the
       * sticky expand control stays in the same place at the top.
       *
       * `max-md:hidden`, not `hidden`, for the reason given on the NavBar's
       * desktop view: a foreign `.hidden` rule must not remove the menu.
       *
       * `overflow-anchor: none`: when something above what is being read
       * grows - someone else writes further up in the same postmortem - the
       * browser scrolls the page by as much, so the words stay where they
       * are. It goes by the first box on the screen, and that was this
       * column: as tall as the page, and never moving. So beside a side menu
       * nothing was held, and the words jumped (#16271).
       */
      className={`${
        isCollapsed
          ? "max-md:hidden md:block w-10 flex-shrink-0 mb-10"
          : "max-md:hidden md:block w-56 lg:w-64 flex-shrink-0 mb-10"
      } transition-[width] duration-200 ease-in-out motion-reduce:transition-none [overflow-anchor:none] ${props.className || ""}`}
      role="navigation"
      aria-label={menuName}
      data-collapsed={isCollapsed ? "true" : "false"}
    >
      {/*
       * Stick below the app header, not at the top of the viewport. The header
       * is sticky too, so a plain `top-6` slides the first menu items behind it
       * as soon as the page scrolls. --app-header-height is measured and
       * published by MasterPage; the 0px fallback keeps this correct on pages
       * that render without a sticky header.
       */}
      <div
        className="sticky"
        style={{ top: "calc(var(--app-header-height, 0px) + 1.5rem)" }}
      >
        {/*
         * rounded-xl and a plain border-gray-200, matching Card and InfoCard.
         * The menu sits directly beside those, and it was the only page-level
         * surface in the product with a 1rem radius and a translucent border —
         * which read as a slightly different shade of white next to them.
         */}
        <div
          className={`
            flex flex-col
            bg-white rounded-xl
            border border-gray-200
            shadow-sm
            overflow-hidden
          `}
          /*
           * Menus longer than the viewport (the Kubernetes cluster menu, for
           * one) would otherwise get pushed back up behind the header near the
           * bottom of a long page. Cap the card to the space left under the
           * header and let the item list scroll inside it instead. That is
           * its height once it sticks below the header; until then it is
           * fitted to end above the window's bottom edge (fitSideMenuCard).
           */
          ref={desktopCardRef}
          style={{
            maxHeight: "calc(100vh - var(--app-header-height, 0px) - 3rem)",
          }}
        >
          {/* Desktop sidebar collapse / expand bar */}
          {isCollapsed ? (
            <Tooltip text="Expand sidebar" isShownOnKeyboardFocusOnly={true}>
              <button
                ref={collapseToggleRef}
                type="button"
                data-testid="side-menu-collapse-toggle"
                aria-label={expandSidebarLabel}
                aria-expanded={!isCollapsed}
                aria-controls={desktopContentId}
                onClick={handleToggleCollapsed}
                className="flex h-10 w-10 items-center justify-center text-gray-500 transition-colors hover:bg-gray-50 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:min-w-11"
              >
                <Icon icon={IconProp.ChevronRight} className="h-4 w-4" />
              </button>
            </Tooltip>
          ) : props.filterPlaceholder ? (
            renderFilterInput(
              <Tooltip
                text="Collapse sidebar"
                isShownOnKeyboardFocusOnly={true}
              >
                <button
                  ref={collapseToggleRef}
                  type="button"
                  data-testid="side-menu-collapse-toggle"
                  aria-label={collapseSidebarLabel}
                  aria-expanded={!isCollapsed}
                  aria-controls={desktopContentId}
                  onClick={handleToggleCollapsed}
                  className="inline-flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-lg text-gray-500 transition-colors hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:min-w-11"
                >
                  <Icon icon={IconProp.ChevronLeft} className="h-4 w-4" />
                </button>
              </Tooltip>,
            )
          ) : (
            <div className="flex flex-shrink-0 items-center justify-end border-b border-gray-100 px-2 py-1.5">
              <button
                ref={collapseToggleRef}
                type="button"
                data-testid="side-menu-collapse-toggle"
                aria-expanded={!isCollapsed}
                aria-controls={desktopContentId}
                onClick={handleToggleCollapsed}
                className="inline-flex items-center gap-1.5 rounded-lg px-2 py-1 text-xs font-medium text-gray-500 transition-colors hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11"
              >
                <Icon
                  icon={IconProp.ChevronLeft}
                  className="h-3.5 w-3.5 flex-shrink-0"
                />
                <span>{collapseSidebarLabel}</span>
              </button>
            </div>
          )}

          {/*
           * Keep the menu body mounted while collapsed (matching
           * SideMenuSection) so CountModelSideMenuItem live counts never
           * re-fetch on every toggle, while `invisible` and `aria-hidden`
           * remove collapsed links from keyboard Tab order and screen readers.
           */}
          <div
            id={desktopContentId}
            aria-hidden={isCollapsed ? true : undefined}
            className={
              isCollapsed
                ? "max-h-0 max-w-0 opacity-0 invisible overflow-hidden pointer-events-none"
                : "flex flex-col min-h-0 flex-1"
            }
          >
            {/* Optional Header */}
            {props.header && (
              <div className="flex-shrink-0 px-3 py-3 border-b border-gray-100 bg-gradient-to-b from-gray-50 to-white">
                {props.header}
              </div>
            )}

            {/*
             * Menu Content. Scrolled, or with entries below its fold, the list
             * fades out at that edge, so the reader sees it goes on - its
             * scrollbar shows only while it scrolls on many screens - and the
             * keyboard's focus stays clear of the fades (SideMenuScroll).
             */}
            {/*
             * The list keeps its tag; role="none" leaves the menu one
             * landmark, the aside's, never an unnamed navigation in it.
             */}
            <nav
              role="none"
              ref={desktopListRef}
              className={`p-2 min-h-0 overflow-y-auto ${SIDE_MENU_SCROLL_PADDING_CLASS_NAME} ${getSideMenuFadeClassName(
                desktopList.hiddenEdges,
              )}`}
              data-hidden-top={desktopList.hiddenEdges.top ? "true" : "false"}
              data-hidden-bottom={
                desktopList.hiddenEdges.bottom ? "true" : "false"
              }
              onScroll={desktopList.onScroll}
            >
              <SideMenuRowListContext.Provider value={rowList}>
                <div className="space-y-1">{renderMenuContent()}</div>
              </SideMenuRowListContext.Provider>
            </nav>

            {/* Optional Footer */}
            {props.footer && (
              <div className="flex-shrink-0 px-3 py-2 border-t border-gray-100 bg-gray-50/50">
                {props.footer}
              </div>
            )}
          </div>
        </div>
      </div>
    </aside>
  );
};

export default SideMenu;
