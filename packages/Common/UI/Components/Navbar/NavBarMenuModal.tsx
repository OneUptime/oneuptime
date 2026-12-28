import Icon from "../Icon/Icon";
import MatchedText from "../CommandPalette/MatchedText";
import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import { translationKey, Translator } from "../../Utils/TranslateTemplate";
import { MAX_PINNED_PRODUCTS } from "../../../Types/Product/ProductPins";
import useTranslator from "../../Utils/UseTranslator";
import KeyboardShortcut, {
  KeyboardShortcutSize,
} from "../KeyboardShortcut/KeyboardShortcut";
import KeyboardKey from "../KeyboardShortcut/KeyboardKey";
import Link from "../Link/Link";
import Navigation from "../../Utils/Navigation";
import useTranslateValue from "../../Utils/Translation";
import IconProp from "../../../Types/Icon/IconProp";
import URL from "../../../Types/API/URL";
import type { MoreMenuHub, MoreMenuItem } from "./NavBar";
import NavBarCategoryToggle, {
  CATEGORY_LIST_COLUMNS,
  NavBarCategoryToggleLayout,
} from "./NavBarCategoryToggle";
import {
  CategoryFolds,
  categoryHasHubs,
  DEFAULT_HIDDEN_PRODUCTS_TITLE,
  getCategoryHeading,
  getHubDescription,
  getHubTitle,
  getItemDescription,
  getItemTitle,
  getMenuItemsWithHidden,
  groupItemsByCategory,
  groupItemsByHub,
  isMoreMenuItemActive,
  MenuCategory,
  MenuHub,
  searchMenuItems,
  useCategoryFolds,
} from "./NavBarMenuCatalog";
import {
  doesMenuShowRecentProducts,
  pickRecentProducts,
  readRecentProductRoutes,
  rememberRecentProductRoute,
} from "./NavBarRecentProducts";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useMemo,
  useRef,
  useState,
  useEffect,
} from "react";

export interface IconColorClasses {
  bg: string;
  ring: string;
  text: string;
}

/*
 * Icon color map carried over from the former NavBarMenuItem, extended with the
 * few colors the dashboard items use (yellow/red/teal) plus a glyph text color
 * so every product renders in its intended color. Unknown colors fall back to
 * indigo. Exported so Home's product directory and resource list paint each
 * product the colour the menu does.
 */
export const ICON_COLOR_CLASSES: Record<string, IconColorClasses> = {
  purple: {
    bg: "bg-purple-50",
    ring: "ring-purple-200",
    text: "text-purple-600",
  },
  blue: { bg: "bg-blue-50", ring: "ring-blue-200", text: "text-blue-600" },
  gray: { bg: "bg-gray-100", ring: "ring-gray-300", text: "text-gray-600" },
  amber: { bg: "bg-amber-50", ring: "ring-amber-200", text: "text-amber-600" },
  green: { bg: "bg-green-50", ring: "ring-green-200", text: "text-green-600" },
  cyan: { bg: "bg-cyan-50", ring: "ring-cyan-200", text: "text-cyan-600" },
  slate: { bg: "bg-slate-100", ring: "ring-slate-300", text: "text-slate-600" },
  indigo: {
    bg: "bg-indigo-50",
    ring: "ring-indigo-200",
    text: "text-indigo-600",
  },
  rose: { bg: "bg-rose-50", ring: "ring-rose-200", text: "text-rose-600" },
  violet: {
    bg: "bg-violet-50",
    ring: "ring-violet-200",
    text: "text-violet-600",
  },
  orange: {
    bg: "bg-orange-50",
    ring: "ring-orange-200",
    text: "text-orange-600",
  },
  stone: { bg: "bg-stone-100", ring: "ring-stone-300", text: "text-stone-600" },
  sky: { bg: "bg-sky-50", ring: "ring-sky-200", text: "text-sky-600" },
  emerald: {
    bg: "bg-emerald-50",
    ring: "ring-emerald-200",
    text: "text-emerald-600",
  },
  yellow: {
    bg: "bg-yellow-50",
    ring: "ring-yellow-200",
    text: "text-yellow-600",
  },
  red: { bg: "bg-red-50", ring: "ring-red-200", text: "text-red-600" },
  teal: { bg: "bg-teal-50", ring: "ring-teal-200", text: "text-teal-600" },
};

export interface ComponentProps {
  items: MoreMenuItem[];
  /*
   * The categories the menu opens on: open every time it opens. Every
   * category, these too, is a row of one list that folds and opens (click,
   * or Enter on its row), and every other one starts folded; folding one of
   * these lasts until the menu closes. Search ignores folding, and the
   * category holding the current page opens by itself. Leave it unset to
   * show every category open, with nothing to fold. See
   * NavBarMenuCatalog.ts for the rules.
   */
  categoriesOpenByDefault?: Array<string> | undefined;
  footer?:
    | {
        title: string;
        description: string;
        link: URL;
      }
    | undefined;
  /*
   * The footer's title and description are in the reader's words already:
   * drawn as given, never looked up again (#7790). So is each text below
   * whose flag says so; left unset, each is English and looked up here.
   */
  isFooterTranslated?: boolean | undefined;
  searchPlaceholder?: string | undefined;
  /*
   * The search box's accessible name: what the box is ("Search products"),
   * without the placeholder's trailing "…", which is a prompt to type and
   * which a screen reader reads out as "dot dot dot" or not at all. Without
   * one the box is named by its placeholder (the Admin Dashboard's "Search
   * admin…"), and without that "Search products" (#7486). Handed over in
   * English: the box looks it up once.
   */
  searchLabel?: string | undefined;
  // In the reader's words already: said as given (#7682).
  isSearchPlaceholderTranslated?: boolean | undefined;
  noResultsText?: string | undefined;
  isNoResultsTextTranslated?: boolean | undefined;
  /*
   * Optional action drawn under the empty state when a search query returns
   * zero matching products (e.g. hand off the query to the command palette,
   * #11668). Handed the trimmed query and the function that closes the menu.
   */
  noResultsAction?:
    | ((query: string, closeMenu: () => void) => ReactElement)
    | undefined;
  /*
   * Optional action drawn continuously in a footer bar whenever a search query
   * is non-empty (both when products match and when none do), e.g. to bridge
   * from the Products menu to the full Cmd/Ctrl+K command palette (#11991).
   */
  searchFooterAction?:
    | ((query: string, closeMenu: () => void) => ReactElement)
    | undefined;
  /*
   * Defaults to visible for direct/legacy consumers. Dashboard hides it when
   * its command palette owns Cmd/Ctrl+K instead of this products menu.
   */
  showCommandKShortcutHint?: boolean | undefined;
  keyboardHint?: string | undefined;
  isKeyboardHintTranslated?: boolean | undefined;
  recentLabel?: string | undefined;
  isRecentLabelTranslated?: boolean | undefined;
  /*
   * The products the project hides (#6814): one more row at the foot of the
   * list, hiddenTitle ("More products"), folded like the other categories.
   * Search finds them, under that row's name; the Recently visited row
   * leaves them out.
   */
  hiddenItems?: Array<MoreMenuItem> | undefined;
  hiddenTitle?: string | undefined;
  /*
   * Drawn under the hidden products once their row is open, while idle,
   * handed the function that closes the menu.
   */
  hiddenFooter?: ((closeMenu: () => void) => ReactElement) | undefined;
  /*
   * The products this person pinned (by key), and the pin on each card that
   * pins or unpins it. Without onTogglePin, cards have no pin.
   */
  pinnedItems?: Array<MoreMenuItem> | undefined;
  onTogglePin?: ((item: MoreMenuItem) => void) | undefined;
  // Whether another product can be pinned; a card's pin is locked when not.
  canPinMore?: boolean | undefined;
  onClose: () => void;
}

// The data-testid of a product card's pin.
export const PRODUCT_PIN_BUTTON_TEST_ID: string = "navbar-menu-pin";

// The data-testid of the box that draws the pin, or keeps it out of sight.
export const PRODUCT_PIN_SLOT_TEST_ID: string = "navbar-menu-pin-slot";

/*
 * One stop of the keyboard cursor, in the order the rows are on screen: a
 * product card, or the heading row of a category that folds.
 */
interface ItemEntry {
  kind: "item";
  key: string;
  flatIndex: number;
  item: MoreMenuItem;
}

interface CategoryEntry {
  kind: "category";
  key: string;
  flatIndex: number;
  category: string;
}

type MenuEntry = ItemEntry | CategoryEntry;

interface MenuHubEntries {
  hub: MoreMenuHub;
  entries: Array<ItemEntry>;
}

interface MenuGroup {
  key: string;
  // The row of the products the project hides (#6814).
  isHiddenRow: boolean;
  // Its place among the groups on screen, for the ids of its heading and body.
  index: number;
  title: string;
  isRecent: boolean;
  // The heading row that folds and opens the group, when it can fold.
  toggle: CategoryEntry | undefined;
  isOpen: boolean;
  // Every product in the group, on screen or folded away.
  items: Array<MoreMenuItem>;
  // The product cards on screen.
  shownEntries: Array<ItemEntry>;
  // Cohesive hub cards for idle categories whose products carry hub metadata.
  shownHubs: Array<MenuHubEntries>;
  // Any unhubbed entries rendered after shownHubs when a category mixes both.
  unhubbedEntries: Array<ItemEntry>;
}

interface RawGroup {
  title: string;
  items: Array<MoreMenuItem>;
  isRecent: boolean;
}

/*
 * What the body is drawn as: a group on its own (Recent, a category that
 * never folds, every category while searching), or a run of categories that
 * fold, drawn together as one list.
 */
interface MenuSection {
  key: string;
  isCategoryList: boolean;
  groups: Array<MenuGroup>;
}

// The element aria-activedescendant points at for an entry.
const entryElementId: (entry: MenuEntry) => string = (
  entry: MenuEntry,
): string => {
  return entry.kind === "category"
    ? `navbar-menu-category-${entry.flatIndex}`
    : `navbar-menu-option-${entry.flatIndex}`;
};

const NavBarMenuModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [query, setQuery] = useState<string>("");
  /*
   * The entry the keyboard cursor is on, by key rather than position: opening
   * a category moves every row below it, and the cursor must stay on the
   * row the user is on. Unset means "the default": the current page's
   * product when idle, the first match while searching.
   */
  const [activeKey, setActiveKey] = useState<string | undefined>(undefined);
  // Drives the open transition (fade + scale-in) on the first paint.
  const [isShown, setIsShown] = useState<boolean>(false);
  // Subtle inline confirmation shown after pinning or unpinning a product.
  const [pinFeedback, setPinFeedback] = useState<string>("");
  const pinFeedbackTimerRef: React.MutableRefObject<ReturnType<
    typeof setTimeout
  > | null> = useRef<ReturnType<typeof setTimeout> | null>(null);
  /*
   * The products opened from this menu before, the most recent first, read
   * once when the menu opens (NavBarRecentProducts.ts).
   */
  const [recentRoutes] = useState<Array<string>>(() => {
    return readRecentProductRoutes();
  });
  const inputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const listboxRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const cellRefs: React.MutableRefObject<Array<HTMLDivElement | null>> = useRef<
    Array<HTMLDivElement | null>
  >([]);
  const groupRefs: React.MutableRefObject<Map<string, HTMLDivElement>> = useRef<
    Map<string, HTMLDivElement>
  >(new Map());
  /*
   * The group (by key and category) of a category just opened, to scroll into
   * view once its products are drawn.
   */
  const groupToReveal: React.MutableRefObject<
    { key: string; category: string } | undefined
  > = useRef<{ key: string; category: string } | undefined>(undefined);
  const revealFrameRef: React.MutableRefObject<number | null> = useRef<
    number | null
  >(null);

  const translator: Translator = useTranslator();
  const hiddenTitle: string =
    props.hiddenTitle || DEFAULT_HIDDEN_PRODUCTS_TITLE;
  const hasHiddenRow: boolean = Boolean(
    props.hiddenItems && props.hiddenItems.length > 0,
  );
  const menuItems: Array<MoreMenuItem> = useMemo(() => {
    return getMenuItemsWithHidden({
      items: props.items,
      hiddenItems: props.hiddenItems,
      hiddenTitle: hiddenTitle,
    });
  }, [props.items, props.hiddenItems, hiddenTitle]);
  const pinnedKeys: Array<string> = (props.pinnedItems || [])
    .map((item: MoreMenuItem): string => {
      return item.key || "";
    })
    .filter((key: string): boolean => {
      return key.length > 0;
    });

  const folds: CategoryFolds = useCategoryFolds(
    menuItems,
    props.categoriesOpenByDefault,
  );

  /*
   * Callers hand us plain English literals (or omit them and take the
   * defaults). Run every user-facing string through the same flat-key lookup
   * the rest of the nav uses, so a caller that has not been wired up to i18n
   * still renders localised text instead of English.
   */
  const { translateString, language } = useTranslateValue();
  const tx: (value: string) => string = (value: string): string => {
    return translateString(value) ?? value;
  };

  // A caller's text in the reader's words already is drawn as given.
  const recentLabel: string =
    props.recentLabel && props.isRecentLabelTranslated
      ? props.recentLabel
      : tx(props.recentLabel || "Recent");
  // The search box's words: a caller's in the reader's words drawn as given.
  const searchWords: (fallback: string) => string = (
    fallback: string,
  ): string => {
    return props.searchPlaceholder && props.isSearchPlaceholderTranslated
      ? props.searchPlaceholder
      : tx(props.searchPlaceholder || fallback);
  };
  const isSearching: boolean = query.trim().length > 0;

  /*
   * A product is found and ranked by its words as drawn, in the reader's
   * language, and by its English, keywords and hub title — title matches
   * before keywords, hubs and descriptions — so typing a product's name
   * always surfaces it first (NavBarMenuCatalog's searchMenuItems).
   */
  const filteredItems: MoreMenuItem[] = useMemo(() => {
    if (!query.trim()) {
      return menuItems;
    }
    return searchMenuItems(menuItems, query, tx);
  }, [menuItems, query, language]);

  /*
   * The "Recent" row: the remembered products of this menu, without the
   * page we're already on, six at most (two full rows of three cards).
   * Only shown while idle (no query), and only in a menu that folds its
   * categories, as the Dashboard's does (doesMenuShowRecentProducts): a
   * menu that shows every product at once, as the Admin Dashboard's six,
   * only drew them a second time above themselves.
   */
  const hasRecentRow: boolean = doesMenuShowRecentProducts(
    props.categoriesOpenByDefault,
  );
  const recentItems: Array<MoreMenuItem> = useMemo(() => {
    return pickRecentProducts(recentRoutes, props.items, isMoreMenuItemActive);
  }, [recentRoutes, props.items]);
  const showsRecentRow: boolean =
    hasRecentRow && !isSearching && recentItems.length > 0;

  /*
   * Group filtered items by category, preserving first-seen order: while
   * idle, that is the catalog's order; while searching, the highest-ranked
   * match decides both which category surfaces first and item order within
   * each category (matching CommandPalette).
   */
  const categoryGroups: Array<MenuCategory> = useMemo(() => {
    return groupItemsByCategory(filteredItems);
  }, [filteredItems]);

  /*
   * Final render order: a "Recent" group (idle only) followed by the category
   * groups. Every row the keyboard cursor can stop on gets its index in that
   * order, so arrow keys, the cursor and the cell refs stay in step: the
   * heading row of a category that folds, then the products shown under it.
   *
   * A category folds only while idle, the ones the menu opens on (the
   * Dashboard's Essentials) as well: they are open, under a row that folds
   * them like any other. Search ignores folding: every match is shown under
   * a plain heading, and the cursor moves over products alone.
   */
  const rawGroups: Array<RawGroup> = [];
  if (showsRecentRow) {
    rawGroups.push({ title: recentLabel, items: recentItems, isRecent: true });
  }
  categoryGroups.forEach((category: MenuCategory) => {
    rawGroups.push({
      title: category.title,
      items: category.items,
      isRecent: false,
    });
  });

  const entries: Array<MenuEntry> = [];
  const groups: Array<MenuGroup> = rawGroups.map(
    (group: RawGroup, index: number): MenuGroup => {
      const canFold: boolean =
        !isSearching && !group.isRecent && folds.isEnabled;
      const isOpen: boolean = !canFold || folds.isOpen(group.title);
      let toggle: CategoryEntry | undefined = undefined;

      if (canFold) {
        toggle = {
          kind: "category",
          key: `category:${group.title}`,
          flatIndex: entries.length,
          category: group.title,
        };
        entries.push(toggle);
      }

      const isHiddenRow: boolean =
        hasHiddenRow && !group.isRecent && group.title === hiddenTitle;
      const shownEntries: Array<ItemEntry> = [];
      const shownHubs: Array<MenuHubEntries> = [];
      const unhubbedEntries: Array<ItemEntry> = [];

      if (isOpen) {
        const useHubs: boolean =
          !isSearching &&
          !group.isRecent &&
          !isHiddenRow &&
          categoryHasHubs(group.items);

        if (useHubs) {
          const groupedHubs: Array<MenuHub> = groupItemsByHub(group.items);
          for (const grouped of groupedHubs) {
            const hubEntries: Array<ItemEntry> = [];
            for (const item of grouped.items) {
              const entry: ItemEntry = {
                kind: "item",
                key: `item:${group.title}:${item.route.toString()}`,
                flatIndex: entries.length,
                item,
              };
              entries.push(entry);
              shownEntries.push(entry);
              hubEntries.push(entry);
            }
            shownHubs.push({ hub: grouped.hub, entries: hubEntries });
          }

          for (const item of group.items) {
            if (item.hub) {
              continue;
            }
            const entry: ItemEntry = {
              kind: "item",
              key: `item:${group.title}:${item.route.toString()}`,
              flatIndex: entries.length,
              item,
            };
            entries.push(entry);
            shownEntries.push(entry);
            unhubbedEntries.push(entry);
          }
        } else {
          group.items.forEach((item: MoreMenuItem) => {
            const entry: ItemEntry = {
              kind: "item",
              key: `${group.isRecent ? "recent" : `item:${group.title}`}:${item.route.toString()}`,
              flatIndex: entries.length,
              item,
            };
            entries.push(entry);
            shownEntries.push(entry);
          });
        }
      }

      return {
        key: group.isRecent ? "recent" : `category:${group.title}`,
        isHiddenRow,
        index,
        title: group.title,
        isRecent: group.isRecent,
        toggle,
        isOpen,
        items: group.items,
        shownEntries,
        shownHubs,
        unhubbedEntries,
      };
    },
  );

  /*
   * The categories that fold are drawn as one list, a row each: one bordered
   * box, Essentials its first row, rather than lines of small capitals that
   * read as headings with nothing under them. Recent, which never folds,
   * keeps its plain heading above the list. Any group that does not fold
   * ends a list, and the next one that does starts another, so the order on
   * screen stays the catalog's.
   */
  const sections: Array<MenuSection> = [];
  groups.forEach((group: MenuGroup) => {
    const folds: boolean = Boolean(group.toggle);
    const previous: MenuSection | undefined = sections[sections.length - 1];

    if (folds && previous?.isCategoryList) {
      previous.groups.push(group);
      return;
    }

    sections.push({
      key: folds ? `list:${group.key}` : group.key,
      isCategoryList: folds,
      groups: [group],
    });
  });

  // Index of the product matching the current page (the "you are here" item).
  const currentFlatIndex: number = entries.findIndex(
    (entry: MenuEntry): boolean => {
      return entry.kind === "item" && isMoreMenuItemActive(entry.item);
    },
  );

  /*
   * Where the cursor is. When idle with a Recent row, the menu opens on its
   * first card, the product used before this one, as switching apps does:
   * the row is the first thing on screen and Enter goes back. The list
   * scrolls to the cursor, so opening on a current product further down
   * (Teams, Logs, Kubernetes) would push the Recent row out of sight.
   * Without a Recent row the menu opens "where you are", on the current
   * page's product (it keeps its dot either way); while searching, on the
   * first result. It always starts on a product, never on a heading row.
   */
  const activeIndex: number = ((): number => {
    if (activeKey !== undefined) {
      const index: number = entries.findIndex((entry: MenuEntry): boolean => {
        return entry.key === activeKey;
      });
      if (index >= 0) {
        return index;
      }
    }
    if (!isSearching && !showsRecentRow && currentFlatIndex >= 0) {
      return currentFlatIndex;
    }
    const firstProductIndex: number = entries.findIndex(
      (entry: MenuEntry): boolean => {
        return entry.kind === "item";
      },
    );
    return firstProductIndex >= 0 ? firstProductIndex : 0;
  })();

  const activeEntry: MenuEntry | undefined = entries[activeIndex];

  // Play the open transition after the first paint, with a hidden-tab fallback.
  useEffect(() => {
    const open: () => void = (): void => {
      setIsShown(true);
    };

    const frame: number = requestAnimationFrame(open);
    const fallbackTimer: ReturnType<typeof setTimeout> = setTimeout(open, 80);

    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(fallbackTimer);
    };
  }, []);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  useEffect(() => {
    return () => {
      if (pinFeedbackTimerRef.current) {
        clearTimeout(pinFeedbackTimerRef.current);
      }
      if (
        revealFrameRef.current !== null &&
        typeof cancelAnimationFrame === "function"
      ) {
        cancelAnimationFrame(revealFrameRef.current);
        revealFrameRef.current = null;
      }
    };
  }, []);

  // Keep the active cell scrolled into view as the selection moves.
  useEffect(() => {
    cellRefs.current[activeIndex]?.scrollIntoView({ block: "nearest" });
  }, [activeIndex]);

  /*
   * A category opened at the bottom of the list would grow below the fold,
   * and look as if nothing happened: bring its products into view.
   *
   * Wait until the category is actually open in this render before consuming
   * groupToReveal (an unrelated intervening render must not consume it while
   * the group is still collapsed). Also fall back to adjusting the listbox's
   * scrollTop directly (and once more on the next animation frame after any
   * late layout/style settles), clamping so a tall group's heading aligns to
   * the top of the listbox rather than scrolling past it.
   */
  useEffect(() => {
    const pending: { key: string; category: string } | undefined =
      groupToReveal.current;
    if (pending === undefined || !folds.isOpen(pending.category)) {
      return;
    }
    groupToReveal.current = undefined;
    const group: HTMLDivElement | undefined = groupRefs.current.get(
      pending.key,
    );
    if (!group) {
      return;
    }

    const revealInListbox: (target: HTMLDivElement) => void = (
      target: HTMLDivElement,
    ): void => {
      const listbox: HTMLDivElement | null = listboxRef.current;
      if (!listbox) {
        return;
      }
      const groupRect: DOMRect = target.getBoundingClientRect();
      const listboxRect: DOMRect = listbox.getBoundingClientRect();
      if (groupRect.height === 0 || listboxRect.height === 0) {
        return;
      }
      const delta: number = Math.min(
        groupRect.bottom - listboxRect.bottom,
        groupRect.top - listboxRect.top,
      );
      if (delta > 0) {
        listbox.scrollTop += delta;
      }
    };

    if (typeof group.scrollIntoView === "function") {
      group.scrollIntoView({ block: "nearest" });
    }
    revealInListbox(group);

    if (typeof requestAnimationFrame === "function") {
      if (
        revealFrameRef.current !== null &&
        typeof cancelAnimationFrame === "function"
      ) {
        cancelAnimationFrame(revealFrameRef.current);
      }
      revealFrameRef.current = requestAnimationFrame(() => {
        revealFrameRef.current = null;
        const currentGroup: HTMLDivElement | undefined = groupRefs.current.get(
          pending.key,
        );
        if (currentGroup) {
          revealInListbox(currentGroup);
        }
      });
    }
  });

  const updateQuery: (value: string) => void = (value: string): void => {
    setQuery(value);
    // A new query puts the cursor back on its first result at the top.
    setActiveKey(undefined);
    if (listboxRef.current) {
      listboxRef.current.scrollTop = 0;
    }
  };

  // Record a selection, in a menu with a Recent row, and close the modal.
  const selectItem: (item: MoreMenuItem) => void = (
    item: MoreMenuItem,
  ): void => {
    if (hasRecentRow) {
      rememberRecentProductRoute(item.route.toString());
    }
    props.onClose();
  };

  // Open a folded category or fold an open one, keeping the cursor on it.
  const toggleCategory: (entry: CategoryEntry) => void = (
    entry: CategoryEntry,
  ): void => {
    if (
      revealFrameRef.current !== null &&
      typeof cancelAnimationFrame === "function"
    ) {
      cancelAnimationFrame(revealFrameRef.current);
      revealFrameRef.current = null;
    }
    if (!folds.isOpen(entry.category)) {
      // A category's heading row and its group share the key.
      groupToReveal.current = { key: entry.key, category: entry.category };
    } else {
      groupToReveal.current = undefined;
    }
    folds.toggle(entry.category);
    setActiveKey(entry.key);
  };

  const moveTo: (index: number) => void = (index: number): void => {
    const entry: MenuEntry | undefined = entries[index];
    if (entry) {
      setActiveKey(entry.key);
    }
  };

  /*
   * Up and Down move to the nearest row above or below, by where the rows
   * are drawn: a category's heading row is one row across the whole menu,
   * and the products under it are a grid of cards.
   */
  const moveVertical: (direction: "up" | "down") => void = (
    direction: "up" | "down",
  ): void => {
    const cells: Array<HTMLDivElement | null> = cellRefs.current;
    const active: HTMLDivElement | null = cells[activeIndex] || null;
    if (!active) {
      return;
    }
    const activeRect: DOMRect = active.getBoundingClientRect();
    const activeCenterX: number = activeRect.left + activeRect.width / 2;

    // Find the nearest row in the requested direction.
    let targetTop: number | null = null;
    for (let i: number = 0; i < entries.length; i++) {
      const cell: HTMLDivElement | null = cells[i] || null;
      if (!cell) {
        continue;
      }
      const top: number = cell.getBoundingClientRect().top;
      if (direction === "down" && top > activeRect.top + 1) {
        if (targetTop === null || top < targetTop) {
          targetTop = top;
        }
      }
      if (direction === "up" && top < activeRect.top - 1) {
        if (targetTop === null || top > targetTop) {
          targetTop = top;
        }
      }
    }
    if (targetTop === null) {
      return;
    }

    /*
     * Within that row, pick the cell whose horizontal center is closest. A
     * heading row spans the whole menu, so from a heading the first product
     * of the row is the one to land on, as when reading.
     */
    const isFromHeading: boolean = activeEntry?.kind === "category";
    let bestIndex: number = activeIndex;
    let bestDistance: number = Number.POSITIVE_INFINITY;
    for (let i: number = 0; i < entries.length; i++) {
      const cell: HTMLDivElement | null = cells[i] || null;
      if (!cell) {
        continue;
      }
      const rect: DOMRect = cell.getBoundingClientRect();
      if (Math.abs(rect.top - targetTop) <= 1) {
        if (isFromHeading) {
          bestIndex = i;
          break;
        }
        const centerX: number = rect.left + rect.width / 2;
        const distance: number = Math.abs(centerX - activeCenterX);
        if (distance < bestDistance) {
          bestDistance = distance;
          bestIndex = i;
        }
      }
    }
    moveTo(bestIndex);
  };

  const handleKeyDown: (
    event: React.KeyboardEvent<HTMLInputElement>,
  ) => void = (event: React.KeyboardEvent<HTMLInputElement>): void => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      props.onClose();
      return;
    }
    if (entries.length === 0) {
      return;
    }
    if (event.key === "ArrowRight") {
      event.preventDefault();
      moveTo(Math.min(activeIndex + 1, entries.length - 1));
    } else if (event.key === "ArrowLeft") {
      event.preventDefault();
      moveTo(Math.max(activeIndex - 1, 0));
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      moveVertical("down");
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      moveVertical("up");
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (!activeEntry) {
        return;
      }
      if (activeEntry.kind === "category") {
        // Enter on a category's row opens it (or folds it again).
        toggleCategory(activeEntry);
        return;
      }
      selectItem(activeEntry.item);
      Navigation.navigate(activeEntry.item.route);
    }
  };

  // A product's card (compact inside a hub card, full-size otherwise).
  const renderProduct: (
    entry: ItemEntry,
    isCompact?: boolean,
  ) => ReactElement = (
    entry: ItemEntry,
    isCompact: boolean = false,
  ): ReactElement => {
    const item: MoreMenuItem = entry.item;
    // Its words in the reader's language, looked up once (#8075).
    const title: string = getItemTitle(item, tx);
    const description: string = getItemDescription(item, tx);
    const flatIndex: number = entry.flatIndex;
    const isActive: boolean = flatIndex === activeIndex;
    const isCurrent: boolean = flatIndex === currentFlatIndex;
    const colors: IconColorClasses =
      ICON_COLOR_CLASSES[item.iconColor || "indigo"] ||
      ICON_COLOR_CLASSES["indigo"]!;
    const canPin: boolean = Boolean(props.onTogglePin && item.key);
    const isPinned: boolean = Boolean(
      item.key && pinnedKeys.includes(item.key),
    );
    const isPinLocked: boolean = !isPinned && props.canPinMore === false;
    return (
      <div
        key={entry.key}
        id={entryElementId(entry)}
        className="group/card relative"
        role="option"
        aria-selected={isActive}
        /*
         * The page the user is on, for screen readers too (its dot is
         * hidden from them). Theme.css keys its dark wash on this.
         */
        aria-current={isCurrent ? "page" : undefined}
        ref={(element: HTMLDivElement | null) => {
          cellRefs.current[flatIndex] = element;
        }}
        onMouseMove={() => {
          setActiveKey(entry.key);
        }}
        onFocus={() => {
          setActiveKey(entry.key);
        }}
      >
        <Link
          to={item.route}
          onClick={() => {
            selectItem(item);
          }}
          className={`group flex h-full items-start rounded-xl border text-left transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
            isCompact ? "gap-2.5 p-2" : "gap-3 p-3"
          } ${canPin ? "pe-9" : ""} ${
            isActive
              ? "border-indigo-300 bg-indigo-50 shadow-sm"
              : isCurrent
                ? "border-indigo-100 bg-indigo-50/40"
                : isCompact
                  ? "border-transparent bg-white/80 hover:border-gray-200 hover:bg-white"
                  : "border-transparent"
          }`}
        >
          <div
            className={`flex flex-shrink-0 items-center justify-center rounded-lg ${colors.bg} ring-1 ${colors.ring} ${
              isCompact ? "h-8 w-8" : "h-10 w-10"
            }`}
          >
            <Icon
              icon={item.icon}
              className={`transition-transform duration-150 group-hover:scale-110 ${colors.text} ${
                isCompact ? "h-4 w-4" : "h-5 w-5"
              }`}
            />
          </div>
          <div className="min-w-0 flex-1">
            <p className="flex items-center gap-1.5 text-sm font-medium text-gray-900">
              <span className="truncate">
                <MatchedText text={title} search={query} />
              </span>
              {isCurrent && (
                <span
                  aria-hidden="true"
                  className="h-1.5 w-1.5 flex-shrink-0 rounded-full bg-indigo-500"
                />
              )}
              {item.attention && item.attention.count > 0 ? (
                /*
                 * What needs someone in it (#12790): OneUptime Health's
                 * findings to fix, in red, or to watch, in amber - the
                 * count drawn, what it counts said.
                 */
                <span
                  data-testid="navbar-menu-attention"
                  data-tone={item.attention.tone}
                  title={item.attention.label}
                  className={`flex-shrink-0 rounded-full px-1.5 text-xs font-semibold leading-4 ring-1 ring-inset ${
                    item.attention.tone === "danger"
                      ? "bg-red-50 text-red-700 ring-red-200"
                      : "bg-amber-50 text-amber-800 ring-amber-200"
                  }`}
                >
                  <span aria-hidden="true">
                    {translator.formatNumber(item.attention.count)}
                  </span>
                  <span className="sr-only">{item.attention.label}</span>
                </span>
              ) : null}
              {item.neededPlan ? (
                /*
                 * Said before the click (#6814): a product the project's
                 * plan cannot use names the plan that can.
                 */
                <span
                  data-testid="navbar-menu-plan"
                  className="flex-shrink-0 rounded-full bg-yellow-50 px-1.5 text-xs font-medium leading-4 text-yellow-800 ring-1 ring-inset ring-yellow-200"
                >
                  {translator.translateTemplate("{{planName}} Plan", {
                    planName: item.neededPlan,
                  })}
                </span>
              ) : item.isNotSetUp ? (
                <span
                  data-testid="navbar-menu-not-set-up"
                  className="flex-shrink-0 text-xs font-normal text-gray-500"
                >
                  {tx("Not set up")}
                </span>
              ) : null}
            </p>
            <p
              className={`mt-0.5 text-xs leading-relaxed text-gray-500 ${
                isCompact ? "line-clamp-2" : "line-clamp-3"
              }`}
            >
              <MatchedText text={description} search={query} />
            </p>
          </div>
        </Link>
        {canPin && (
          /*
           * Beside the card's link, never inside it: the pin keeps the
           * product in the bar, beside Home and Products. Reachable by both
           * pointer and keyboard (Tab + Enter/Space), while a pointer press
           * still keeps keyboard focus in the search box. Drawn when pinned,
           * hovered, active, or focused; with five pinned, a sixth is locked,
           * in the shared locked look (ButtonStates).
           */
          <span
            data-testid={PRODUCT_PIN_SLOT_TEST_ID}
            className={`absolute end-2 top-2 transition-opacity duration-150 ${
              isPinned || isActive
                ? "opacity-100"
                : "opacity-0 group-hover/card:opacity-100 group-focus-within/card:opacity-100 focus-within:opacity-100"
            }`}
          >
            <button
              type="button"
              data-testid={PRODUCT_PIN_BUTTON_TEST_ID}
              aria-pressed={isPinned}
              aria-label={translator.translateTemplate(
                isPinned ? "Unpin {{product}}" : "Pin {{product}}",
                { product: title },
              )}
              title={
                isPinLocked
                  ? translator.translatePlural(
                      {
                        one: "You can pin up to {{count}} product. Unpin one first.",
                        other:
                          "You can pin up to {{count}} products. Unpin one first.",
                      },
                      MAX_PINNED_PRODUCTS,
                    )
                  : translator.translateTemplate(
                      isPinned ? "Unpin {{product}}" : "Pin {{product}}",
                      { product: title },
                    )
              }
              disabled={isPinLocked}
              onMouseDown={(event: React.MouseEvent<HTMLButtonElement>) => {
                event.preventDefault();
              }}
              onClick={(event: React.MouseEvent<HTMLButtonElement>) => {
                event.stopPropagation();
                props.onTogglePin?.(item);
                const feedback: string = translator.translateTemplate(
                  isPinned ? "Unpinned {{product}}" : "Pinned {{product}}",
                  { product: title },
                );
                setPinFeedback(feedback);
                if (pinFeedbackTimerRef.current) {
                  clearTimeout(pinFeedbackTimerRef.current);
                }
                pinFeedbackTimerRef.current = setTimeout(() => {
                  setPinFeedback("");
                  pinFeedbackTimerRef.current = null;
                }, 2500);
              }}
              className={`block rounded-md p-1.5 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                isPinned ? "text-indigo-600" : "text-gray-400"
              } ${getHandDrawnButtonStateClassName({
                isLocked: isPinLocked,
                hoverClassName: isPinned
                  ? "hover:bg-gray-100"
                  : "hover:bg-gray-100 hover:text-gray-700",
              })}`}
            >
              <Icon icon={IconProp.Pin} className="h-4 w-4" />
            </button>
          </span>
        )}
      </div>
    );
  };

  /*
   * One group: its heading (a category's row, or a plain heading) and the
   * product cards shown under it. A category that folds is a row of the list
   * of categories, its products drawn inside the list under its row.
   */
  const renderGroup: (group: MenuGroup) => ReactElement = (
    group: MenuGroup,
  ): ReactElement => {
    const headingId: string = `navbar-menu-heading-${group.index}`;
    const bodyId: string = `navbar-menu-group-${group.index}`;
    /*
     * The Recent row's heading is the menu's own, worded above; a
     * category's is its items' words, looked up once (#8075).
     */
    const title: string = group.isRecent
      ? group.title
      : getCategoryHeading(group, tx);
    const toggle: CategoryEntry | undefined = group.toggle;

    return (
      <div
        key={group.key}
        role="group"
        aria-labelledby={headingId}
        ref={(element: HTMLDivElement | null) => {
          if (element) {
            groupRefs.current.set(group.key, element);
          } else {
            groupRefs.current.delete(group.key);
          }
        }}
        className={
          toggle ? "col-span-full grid grid-cols-subgrid" : "mb-6 last:mb-1"
        }
      >
        {toggle ? (
          <NavBarCategoryToggle
            layout={NavBarCategoryToggleLayout.Columns}
            title={title}
            itemTitles={group.items.map((item: MoreMenuItem): string => {
              return getItemTitle(item, tx);
            })}
            isOpen={group.isOpen}
            onToggle={() => {
              toggleCategory(toggle);
            }}
            controlsId={bodyId}
            headingId={headingId}
            id={entryElementId(toggle)}
            isActive={toggle.flatIndex === activeIndex}
            rowRef={(element: HTMLDivElement | null) => {
              cellRefs.current[toggle.flatIndex] = element;
            }}
            onMouseMove={() => {
              setActiveKey(toggle.key);
            }}
            keepsFocusOnClick={true}
          />
        ) : (
          /*
           * In a menu that folds, a plain heading (Recent, or any category
           * while searching) lines its text up with the icons of the cards
           * and the names of the category rows.
           */
          <div
            className={`mb-2.5 flex items-center gap-1.5 ${
              folds.isEnabled ? "border border-transparent px-3" : "px-1"
            }`}
          >
            {group.isRecent && (
              <Icon
                icon={IconProp.Clock}
                className="h-3.5 w-3.5 text-gray-500"
              />
            )}
            <h3
              id={headingId}
              className="text-[11px] font-semibold uppercase tracking-[0.1em] text-gray-500"
            >
              {title}
            </h3>
          </div>
        )}
        {group.shownEntries.length > 0 &&
          (group.shownHubs.length > 0 ? (
            <div
              id={bodyId}
              className={`grid grid-cols-1 gap-3 ${
                group.shownHubs.length > 1 ? "sm:grid-cols-2" : ""
              } ${toggle ? "col-span-full px-3 pb-3 pt-1 ou-animate-panel-in" : ""}`}
            >
              {group.shownHubs.map((hubGroup: MenuHubEntries): ReactElement => {
                const hubTitle: string = getHubTitle(hubGroup.hub, tx);
                const hubDescription: string | undefined = getHubDescription(
                  hubGroup.hub,
                  tx,
                );
                const hubColors: IconColorClasses =
                  ICON_COLOR_CLASSES[hubGroup.hub.iconColor || "blue"] ||
                  ICON_COLOR_CLASSES["blue"]!;
                const isSingleHub: boolean = group.shownHubs.length === 1;

                return (
                  <div
                    key={hubGroup.hub.id}
                    data-testid="navbar-menu-hub-card"
                    data-hub-id={hubGroup.hub.id}
                    className="rounded-xl border border-gray-200/80 bg-gray-50/50 p-3"
                  >
                    <div className="mb-2 flex items-start gap-2.5 px-1">
                      {hubGroup.hub.icon && (
                        <div
                          className={`mt-0.5 flex h-6 w-6 flex-shrink-0 items-center justify-center rounded-md ${hubColors.bg} ring-1 ${hubColors.ring}`}
                        >
                          <Icon
                            icon={hubGroup.hub.icon}
                            className={`h-3.5 w-3.5 ${hubColors.text}`}
                          />
                        </div>
                      )}
                      <div className="min-w-0 flex-1">
                        <p className="text-xs font-semibold text-gray-900">
                          {hubTitle}
                        </p>
                        {hubDescription && (
                          <p className="text-xs text-gray-500">
                            {hubDescription}
                          </p>
                        )}
                      </div>
                    </div>
                    <div
                      className={
                        isSingleHub
                          ? "grid grid-cols-1 gap-1.5 sm:grid-cols-3"
                          : "grid grid-cols-1 gap-1"
                      }
                    >
                      {hubGroup.entries.map((entry: ItemEntry) => {
                        return renderProduct(entry, true);
                      })}
                    </div>
                  </div>
                );
              })}
              {group.unhubbedEntries.length > 0 && (
                <div className="col-span-full grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
                  {group.unhubbedEntries.map((entry: ItemEntry) => {
                    return renderProduct(entry, false);
                  })}
                </div>
              )}
            </div>
          ) : (
            <div
              id={bodyId}
              className={`grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3 ${
                toggle ? "col-span-full px-2 pb-2 ou-animate-panel-in" : ""
              }`}
            >
              {group.shownEntries.map((entry: ItemEntry) => {
                return renderProduct(entry, false);
              })}
              {group.isHiddenRow && !isSearching && props.hiddenFooter && (
                <div
                  data-testid="navbar-menu-hidden-footer"
                  className="col-span-full px-1 pb-1 text-xs text-gray-500"
                >
                  {props.hiddenFooter(props.onClose)}
                </div>
              )}
            </div>
          ))}
      </div>
    );
  };

  const foldableCategories: Array<string> = groups
    .filter((group: MenuGroup): boolean => {
      return Boolean(group.toggle);
    })
    .map((group: MenuGroup): string => {
      return group.title;
    });
  const canShowExpandCollapseToggle: boolean =
    !isSearching && folds.isEnabled && foldableCategories.length > 1;
  const areAllCategoriesOpen: boolean =
    canShowExpandCollapseToggle &&
    foldableCategories.every((category: string): boolean => {
      return folds.isOpen(category);
    });
  const canShowPinStatus: boolean = Boolean(props.onTogglePin);
  const showToolbarStrip: boolean =
    canShowPinStatus || canShowExpandCollapseToggle;

  return (
    <div
      className="relative z-50"
      role="dialog"
      aria-modal="true"
      aria-label={tx("Products menu")}
      onKeyDown={(event: React.KeyboardEvent<HTMLDivElement>) => {
        if (event.key === "Escape" && !event.defaultPrevented) {
          event.preventDefault();
          props.onClose();
        }
      }}
    >
      {/* Backdrop */}
      <div
        data-testid="navbar-menu-backdrop"
        className={`fixed inset-0 bg-gray-900/50 backdrop-blur-sm transition-opacity duration-150 ease-out motion-reduce:transition-none ${
          isShown ? "opacity-100" : "opacity-0"
        }`}
      />

      {/* Scroll + click-away container */}
      <div
        className="fixed inset-0 z-50 overflow-y-auto"
        onClick={props.onClose}
      >
        <div className="flex min-h-full items-start justify-center p-4 sm:p-6">
          {/*
           * Once settled the panel carries no transform at all — a lingering
           * scale or translate would make it a containing block for
           * position:fixed descendants (the Modal invariant).
           */}
          <div
            data-testid="navbar-menu-panel"
            className={`relative mt-[6vh] flex w-full max-w-4xl flex-col overflow-hidden rounded-2xl bg-white shadow-2xl ring-1 ring-gray-900/5 transition duration-150 ease-out motion-reduce:transition-none ${
              isShown
                ? "opacity-100"
                : "translate-y-1.5 scale-[0.985] opacity-0"
            }`}
            style={{ maxHeight: "80vh" }}
            onClick={(event: React.MouseEvent<HTMLDivElement>) => {
              event.stopPropagation();
            }}
          >
            {/* Search header */}
            <div className="flex items-center gap-3 border-b border-gray-100 px-5 py-4">
              <Icon
                icon={IconProp.Search}
                className="h-5 w-5 flex-shrink-0 text-gray-400"
              />
              <input
                data-unsaved-changes-ignore
                ref={inputRef}
                type="text"
                role="combobox"
                aria-expanded={true}
                aria-controls="navbar-menu-listbox"
                aria-activedescendant={
                  activeEntry ? entryElementId(activeEntry) : undefined
                }
                aria-label={
                  props.searchLabel
                    ? tx(props.searchLabel)
                    : searchWords(translationKey("Search products"))
                }
                autoComplete="off"
                autoCorrect="off"
                autoCapitalize="off"
                spellCheck={false}
                value={query}
                onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                  updateQuery(event.target.value);
                }}
                onKeyDown={handleKeyDown}
                placeholder={searchWords(translationKey("Search…"))}
                className="flex-1 border-0 bg-transparent p-0 text-base text-gray-900 placeholder-gray-400 focus:outline-none focus:ring-0"
              />
              {query ? (
                <button
                  type="button"
                  aria-label={tx("Clear search")}
                  onClick={() => {
                    updateQuery("");
                    inputRef.current?.focus();
                  }}
                  className="flex h-6 w-6 flex-shrink-0 items-center justify-center rounded-full text-gray-400 transition-colors hover:bg-gray-100 hover:text-gray-600"
                >
                  <Icon icon={IconProp.Close} className="h-4 w-4" />
                </button>
              ) : props.showCommandKShortcutHint !== false ? (
                /* OS-appropriate hint: ⌘ K on a Mac, Ctrl K elsewhere. */
                <KeyboardShortcut
                  keys={[KeyboardKey.Mod, "K"]}
                  size={KeyboardShortcutSize.Small}
                  className="max-sm:hidden sm:inline-flex"
                />
              ) : null}
            </div>

            {/* Pinned-count status, inline pin feedback, and Expand/Collapse all */}
            {showToolbarStrip && (
              <div
                data-testid="navbar-menu-toolbar"
                className="flex flex-wrap items-center justify-between gap-2 border-b border-gray-100 bg-gray-50/60 px-5 py-2"
              >
                <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
                  {canShowPinStatus && (
                    <span
                      data-testid="navbar-menu-pin-count"
                      className="inline-flex items-center gap-1.5 text-xs font-medium tabular-nums text-gray-600"
                    >
                      <Icon
                        icon={IconProp.Pin}
                        className="h-3.5 w-3.5 flex-none text-gray-400"
                      />
                      <span>
                        {translator.translateTemplate(
                          "{{pinned}}/{{max}} pinned",
                          {
                            pinned: translator.formatNumber(pinnedKeys.length),
                            max: translator.formatNumber(MAX_PINNED_PRODUCTS),
                          },
                        )}
                      </span>
                    </span>
                  )}
                  {pinFeedback && (
                    <span
                      data-testid="navbar-menu-pin-feedback"
                      role="status"
                      aria-live="polite"
                      className="ou-animate-fade-in text-xs font-medium text-emerald-700"
                    >
                      {pinFeedback}
                    </span>
                  )}
                </div>
                {canShowExpandCollapseToggle && (
                  <button
                    type="button"
                    data-testid="navbar-menu-toggle-all"
                    onMouseDown={(
                      event: React.MouseEvent<HTMLButtonElement>,
                    ) => {
                      event.preventDefault();
                    }}
                    onClick={() => {
                      folds.setAllOpen(
                        foldableCategories,
                        !areAllCategoriesOpen,
                      );
                    }}
                    className="ms-auto inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-xs font-medium text-gray-600 transition-colors hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  >
                    {areAllCategoriesOpen
                      ? tx("Collapse all")
                      : tx("Expand all")}
                  </button>
                )}
              </div>
            )}

            {/* Body */}
            <div
              ref={listboxRef}
              id="navbar-menu-listbox"
              role="listbox"
              aria-label={tx("Products")}
              className="flex-1 overflow-y-auto overscroll-contain px-5 pb-5 pt-4"
            >
              {entries.length === 0 ? (
                <div className="flex flex-col items-center justify-center py-16 text-center">
                  <div className="mb-3 flex h-12 w-12 items-center justify-center rounded-full bg-gray-50 ring-1 ring-gray-100">
                    <Icon
                      icon={IconProp.Search}
                      className="h-5 w-5 text-gray-400"
                    />
                  </div>
                  <p className="text-sm font-medium text-gray-900">
                    {props.noResultsText && props.isNoResultsTextTranslated
                      ? props.noResultsText
                      : tx(props.noResultsText || "No results found.")}
                  </p>
                  {query && (
                    <p className="mt-1 text-xs text-gray-500">
                      &ldquo;{query}&rdquo;
                    </p>
                  )}
                  {query.trim() && props.noResultsAction && (
                    <div
                      data-testid="navbar-menu-no-results-action"
                      className="mt-4"
                    >
                      {props.noResultsAction(query.trim(), props.onClose)}
                    </div>
                  )}
                </div>
              ) : (
                sections.map((section: MenuSection): ReactNode => {
                  if (!section.isCategoryList) {
                    return (
                      <React.Fragment key={section.key}>
                        {section.groups.map(renderGroup)}
                      </React.Fragment>
                    );
                  }

                  return (
                    <div
                      key={section.key}
                      className={`mb-6 grid last:mb-1 ${CATEGORY_LIST_COLUMNS} gap-x-3 divide-y divide-gray-100 overflow-hidden rounded-xl border border-gray-200`}
                    >
                      {section.groups.map(renderGroup)}
                    </div>
                  );
                })
              )}
            </div>

            {/* Persistent Cmd+K search bridge while typing */}
            {isSearching && props.searchFooterAction && (
              <div
                data-testid="navbar-menu-search-footer"
                className="border-t border-gray-100 bg-gray-50/80 px-5 py-2.5"
              >
                {props.searchFooterAction(query.trim(), props.onClose)}
              </div>
            )}

            {/* Footer */}
            {props.footer && (
              <div className="flex items-center justify-between gap-4 border-t border-gray-100 bg-gray-50/80 px-5 py-3">
                <Link
                  to={props.footer.link}
                  openInNewTab={true}
                  className="group flex min-w-0 items-center gap-3"
                >
                  <div className="flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-lg bg-gray-900 transition-colors group-hover:bg-gray-700">
                    <Icon
                      icon={IconProp.GitHub}
                      className="h-4 w-4 text-white"
                    />
                  </div>
                  <div className="min-w-0 text-left">
                    {/* A div, not a p: Icon draws a div, which a p cannot hold. */}
                    <div className="flex items-center gap-1 text-sm font-medium text-gray-900">
                      <span className="truncate">
                        {props.isFooterTranslated
                          ? props.footer.title
                          : tx(props.footer.title)}
                      </span>
                      <Icon
                        icon={IconProp.ExternalLink}
                        className="h-3 w-3 flex-shrink-0 text-gray-400 opacity-0 transition-opacity duration-150 group-hover:opacity-100 group-focus-visible:opacity-100"
                      />
                    </div>
                    <p className="truncate text-xs text-gray-500">
                      {props.isFooterTranslated
                        ? props.footer.description
                        : tx(props.footer.description)}
                    </p>
                  </div>
                </Link>
                {props.keyboardHint && (
                  <div
                    aria-label={
                      props.isKeyboardHintTranslated
                        ? props.keyboardHint
                        : tx(props.keyboardHint)
                    }
                    className="max-md:hidden flex-shrink-0 items-center gap-2 text-xs text-gray-400 md:flex"
                  >
                    <KeyboardShortcut
                      keys={[KeyboardKey.ArrowUp, KeyboardKey.ArrowDown]}
                    />
                    <KeyboardShortcut keys={[KeyboardKey.Enter]} />
                    <KeyboardShortcut keys={[KeyboardKey.Escape]} />
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};

export default NavBarMenuModal;
