import Button, { ButtonStyleType } from "../Button/Button";
import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import { isShortTitleInName } from "../Button/ShortButtonWords";
import { CardButtonSchema } from "../Card/Card";
import CardMoreMenu from "../Card/CardMoreMenu";
import Icon from "../Icon/Icon";
import MoreMenuItem from "../MoreMenu/MoreMenuItem";
import Pill, { PillSize } from "../Pill/Pill";
import { PillTone } from "../Pill/PillTone";
import IconProp from "../../../Types/Icon/IconProp";
import useTranslateValue from "../../Utils/Translation";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import useIsBelowWidth, {
  PHONE_BELOW_WIDTH_IN_PX,
} from "../../Utils/UseIsBelowWidth";
import {
  hasOpenModalDialog,
  shouldIgnoreGlobalKeyPress,
} from "../../Utils/GlobalKeyboardShortcut";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useEffect,
  useRef,
} from "react";

/*
 * The controls at the right of a table's card header: its search, the main
 * button and the ⋯ that holds everything else (Refresh, Filter, Columns, a
 * sort order). Every list in the product draws them from here - the model
 * tables (BaseModelTable) and the tables a page builds on Common's Table
 * itself (Session Replay, a host's processes, a cluster's events) - so a
 * table's header looks and works the same wherever it is: one height, one
 * search, one ⋯, never a lone icon nudged into place beside the title.
 *
 *   [🔍 Search…  /] [saved views] [+ Create] [⋯]
 */

/*
 * The row of a table's header controls. On a phone (below md) it takes the
 * card's width.
 */
export const TABLE_HEADER_TOOLBAR_CLASS_NAME: string =
  "flex flex-wrap items-center justify-end gap-3 max-md:w-full [[data-actions-under-title=true]_&]:w-full";

/*
 * The search while it is folded to its "Search... /" pill: 14rem from md
 * up. On a phone it fills its line - beside the buttons where they fit, on
 * a line of its own where they do not - never narrower than 11rem; and so
 * it does from md up while the header's controls are on a line of their
 * own under the title (Card's CARD_HEADER_ACTIONS_UNDER_TITLE_ATTRIBUTE):
 * between 768 and about 1100px beside a side menu it was a 14rem pill hung
 * at the right edge of an empty line.
 */
export const TABLE_HEADER_SEARCH_CLASS_NAME: string =
  "max-md:min-w-[11rem] max-md:flex-1 md:w-56 [[data-actions-under-title=true]_&]:min-w-[11rem] [[data-actions-under-title=true]_&]:flex-1";

/*
 * The search opened: the card's width on a phone, a wide bar from md up -
 * the line's width while the controls are under the title.
 */
export const TABLE_HEADER_OPEN_SEARCH_CLASS_NAME: string =
  "w-full md:w-[26rem] lg:w-[32rem] [[data-actions-under-title=true]_&]:flex-1";

/*
 * The search opened in a header whose controls stay beside it (see
 * TableHeaderToolbar's keepButtonsWhileSearching): a little narrower from md
 * up, so the bar, a time range picker and the ⋯ still share the title's line
 * on a laptop's card.
 */
export const TABLE_HEADER_OPEN_SEARCH_BESIDE_BUTTONS_CLASS_NAME: string =
  "w-full md:w-[20rem] lg:w-[24rem] [[data-actions-under-title=true]_&]:flex-1";

/*
 * The buttons beside an opened search, folded away to no width. They clip
 * what they hold while folded: their buttons, drawn on past a box of no
 * width, reached 31px past a phone's screen and let the whole page scroll
 * sideways. Only while folded - the ⋯ menu opens out of them otherwise.
 * And their words keep to one line: squeezed to no width, "Create
 * Monitor" broke over two, the folded box stood 58px tall, and the opened
 * search dropped 10px below the card's title. Hidden from the keyboard too
 * (invisible, once their fold has run): Tab from the opened search went on
 * to buttons nobody could see.
 */
export const TABLE_HEADER_FOLDED_BUTTONS_CLASS_NAME: string =
  "max-w-0 -ml-3 gap-0 opacity-0 pointer-events-none overflow-hidden whitespace-nowrap invisible";

/*
 * The box the buttons are in, folded or not - and none at all while it
 * holds nothing (empty:hidden): a header that is its search alone, as the
 * Hunt Library's is, still gave the empty box the row's gap, and on a
 * phone the search stopped 12px short of the card's edge.
 */
export const TABLE_HEADER_BUTTONS_BOX_CLASS_NAME: string =
  "flex items-center transition-all duration-300 ease-out empty:hidden";

/*
 * The same buttons, unfolded. On a phone they wrap onto a second line, at
 * the right edge, when they do not fit on one - Saved Views over the main
 * button and the ⋯ - each as wide as its words (a Button fills a phone's
 * line by default). Squeezed onto one line, Saved Views and the main
 * button broke their words ("Create / On-Call / Schedule" stood three
 * lines tall), and in German "Gespeicherte Ansichten" ran past the card's
 * left edge.
 *
 * And no wider than the row (min-w-0): the box was as wide as its widest
 * item's one line, so a time range picker holding a custom range that
 * names its years ("Nov 12, 2025, 9:49 AM – Nov 12, 2026, 9:49 AM") ran
 * 49px past the card's left edge at 390px instead of cutting the range
 * short, as the picker does in a row that lets it. An item no row can
 * shrink keeps its width, as before.
 */
export const TABLE_HEADER_BUTTONS_CLASS_NAME: string =
  "min-w-0 max-w-[900px] gap-3 opacity-100 max-md:flex-wrap max-md:justify-end max-md:[&>button]:w-auto max-md:[&>*>button]:w-auto";

/*
 * The main button and the ⋯, one item of that row
 * (renderTableHeaderMainAndMore): where the row wraps they move to the
 * next line together. A main button too long to share its line with the ⋯
 * - "Create Maintenance Event" on a 390px phone - says its short
 * words there (CardButtonSchema.phoneTitle, "Create"); one without them
 * breaks its words beside it. As two items of the row, the ⋯ wrapped onto
 * a line of its own under a main button that filled the line. Each as
 * wide as its words, as in the row.
 */
export const TABLE_HEADER_MAIN_AND_MORE_CLASS_NAME: string =
  "flex items-center gap-3 max-md:[&>button]:w-auto max-md:[&>*>button]:w-auto";

/*
 * Every control in the row is one height: 38px at every width, the height
 * of a card's buttons (Button's normal size) and of the ⋯
 * (CARD_MORE_MENU_TRIGGER_CLASS_NAME). A picker drawn beside them - a time
 * range - takes this box so it does not sit a size smaller than its
 * neighbours. It was 42px on a phone, the height a button stood there in
 * its larger words, until every button became one frame in text-sm
 * (#9128): a phone's search and ⋯ then stood 4px taller than the Create
 * beside them.
 */
export const TABLE_HEADER_CONTROL_HEIGHT_CLASS_NAME: string = "py-2";

/*
 * The "/" key hint in a table's search, folded and opened. Its own line is
 * 12px: with its padding and border it stays inside the search's 20px line.
 * On the line it inherited (15px for its 10px text) it stood 21px tall and
 * made every table's search 39px beside its 38px buttons.
 */
export const TABLE_HEADER_SEARCH_KEY_HINT_CLASS_NAME: string =
  "max-sm:hidden flex-none select-none items-center rounded border border-gray-200 bg-gray-50 px-1.5 py-0.5 font-mono text-[10px] font-medium leading-3 text-gray-500 sm:inline-flex";

/*
 * The x that empties a table's opened search. Tab reaches it from the box,
 * so it shows where the focus is the way the header's other buttons do -
 * the browser's own black ring was drawn round it instead.
 *
 * Its circle (22px) hangs over the search's 20px line rather than growing
 * it (-my-1): it appears with the first letter typed, and the search grew
 * to 40px with it, the card's description and chips moving 2px down under
 * the reader's typing, the box standing taller than the buttons beside it.
 */
export const TABLE_HEADER_SEARCH_CLEAR_BUTTON_CLASS_NAME: string =
  "-my-1 flex-none rounded-full p-1 text-gray-400 transition-colors hover:bg-gray-100 hover:text-gray-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500";

/*
 * The folded search's "Search…  /" pill. It shows the keyboard's focus as
 * the header's other controls do - the time range, the main button, the ⋯
 * - with the indigo ring, where the browser drew its own black one.
 */
export const TABLE_HEADER_SEARCH_PILL_FOCUS_CLASS_NAME: string =
  "focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2";

/*
 * The labels of the ⋯'s items that are icon-only buttons in the header
 * (Refresh, Filter, ...), in English: MoreMenuItem looks each one up in the
 * reader's language.
 */
const ICON_BUTTON_LABELS: Partial<Record<IconProp, string>> = {
  [IconProp.Refresh]: translationKey("Refresh"),
  [IconProp.Filter]: translationKey("Filter"),
  [IconProp.Add]: translationKey("Add"),
  [IconProp.Help]: translationKey("Help"),
  [IconProp.Book]: translationKey("Documentation"),
  [IconProp.Play]: translationKey("Watch Demo"),
  [IconProp.Search]: translationKey("Search"),
  [IconProp.TableCells]: translationKey("Columns"),
};

// The word an icon-only header button goes by in the ⋯ menu.
export function getTableHeaderButtonLabel(icon: IconProp | undefined): string {
  return (icon && ICON_BUTTON_LABELS[icon]) || "Action";
}

export interface TableHeaderButtonSplit {
  // The button the header keeps in sight, or null when there is none.
  main: CardButtonSchema | null;
  // Everything the ⋯ holds, in order.
  rest: Array<CardButtonSchema | ReactElement>;
}

/*
 * The "primary" button is the one with NORMAL style and the Add icon - the
 * Create button that BaseModelTable injects automatically. The header shows
 * it beside the search and keeps everything else behind the ⋯. If there is
 * no such button the first NORMAL- or PRIMARY-styled one is the main one.
 * PRIMARY is treated as a main candidate because it explicitly marks a
 * primary action (e.g. "Run Runbook") - hiding it in the overflow menu
 * defeats the purpose of the style. Icon-only buttons (Refresh, Filter,
 * Columns) are never the main one.
 */
export function splitTableHeaderButtons(
  buttons: Array<CardButtonSchema | ReactElement>,
): TableHeaderButtonSplit {
  let mainIndex: number = -1;

  for (let i: number = 0; i < buttons.length; i++) {
    const button: CardButtonSchema | ReactElement = buttons[i]!;

    if (React.isValidElement(button)) {
      continue;
    }

    const schema: CardButtonSchema = button as CardButtonSchema;

    if (
      schema.buttonStyle === ButtonStyleType.NORMAL &&
      schema.icon === IconProp.Add
    ) {
      mainIndex = i;
      break;
    }
  }

  if (mainIndex < 0) {
    for (let i: number = 0; i < buttons.length; i++) {
      const button: CardButtonSchema | ReactElement = buttons[i]!;

      if (React.isValidElement(button)) {
        continue;
      }

      const style: ButtonStyleType | undefined = (button as CardButtonSchema)
        .buttonStyle;

      if (
        style === ButtonStyleType.NORMAL ||
        style === ButtonStyleType.PRIMARY
      ) {
        mainIndex = i;
        break;
      }
    }
  }

  if (mainIndex < 0) {
    return { main: null, rest: buttons };
  }

  return {
    main: buttons[mainIndex] as CardButtonSchema,
    rest: [...buttons.slice(0, mainIndex), ...buttons.slice(mainIndex + 1)],
  };
}

/*
 * The main button, as the header draws it. On a phone it says its short
 * words when it has them (CardButtonSchema.phoneTitle): beside the ⋯
 * there, "Create Maintenance Event" broke onto two lines and
 * stood twice as tall as the ⋯. Named by its whole title, which holds the
 * short words (ShortButtonWords), so a voice command and a screen reader
 * still find it by what it does; from md up it says the whole title.
 */
const TableHeaderMainButton: FunctionComponent<{
  button: CardButtonSchema;
}> = (props: { button: CardButtonSchema }): ReactElement => {
  const { translateString } = useTranslateValue();
  const isPhone: boolean = useIsBelowWidth(PHONE_BELOW_WIDTH_IN_PX);
  const button: CardButtonSchema = props.button;
  const isShortened: boolean =
    isPhone &&
    isShortTitleInName({
      title: translateString(button.title),
      shortTitle: translateString(button.phoneTitle),
    });

  return (
    <Button
      title={isShortened ? button.phoneTitle : button.title}
      ariaLabel={isShortened ? button.title : undefined}
      buttonStyle={button.buttonStyle}
      buttonSize={button.buttonSize}
      className={button.className}
      onClick={() => {
        if (button.disabled) {
          return;
        }

        button.onClick?.();
      }}
      disabled={button.disabled}
      tooltip={button.tooltip}
      icon={button.icon}
      shortcutKey={button.shortcutKey}
      dataTestId="card-button"
      isLoading={button.isLoading}
    />
  );
};

export function renderTableHeaderMainButton(
  button: CardButtonSchema,
): ReactElement {
  return (
    <TableHeaderMainButton key="model-table-main-action" button={button} />
  );
}

export interface TableHeaderMoreMenuOptions {
  /*
   * Drawn first, as they are: a sort order's section of ticked choices
   * (MoreMenuSection), as a feed's ⋯ has.
   */
  sections?: Array<ReactElement> | undefined;
  dataTestId?: string | undefined;
}

/*
 * The ⋯ at the end of a table's header and what it holds: a button by its
 * title (an icon-only one by the word for its icon), any other element in a
 * padded row of its own. Null when there is nothing to put in it.
 */
export function renderTableHeaderMoreMenu(
  items: Array<CardButtonSchema | ReactElement>,
  options?: TableHeaderMoreMenuOptions,
): ReactElement | null {
  const sections: Array<ReactElement> = options?.sections || [];

  if (items.length === 0 && sections.length === 0) {
    return null;
  }

  const children: Array<ReactElement> = [
    ...sections,
    ...items.map((item: CardButtonSchema | ReactElement, index: number) => {
      if (React.isValidElement(item)) {
        return (
          <div key={`more-${index}`} className="px-2 py-1">
            {item}
          </div>
        );
      }

      const button: CardButtonSchema = item as CardButtonSchema;
      const label: string =
        button.title || getTableHeaderButtonLabel(button.icon);

      return (
        <MoreMenuItem
          key={`more-${index}`}
          text={label}
          icon={button.icon}
          onClick={() => {
            if (!button.disabled) {
              button.onClick?.();
            }
          }}
          isDisabled={button.disabled}
          tooltip={button.tooltip}
        />
      );
    }),
  ];

  // The same ⋯ every card header has: a feed's, too.
  return (
    <CardMoreMenu key="model-table-more-menu" dataTestId={options?.dataTestId}>
      {children}
    </CardMoreMenu>
  );
}

/*
 * The main button and the ⋯ beside it, kept together in a toolbar's row
 * (TABLE_HEADER_MAIN_AND_MORE_CLASS_NAME). Either one alone is drawn as
 * it is; null when there is neither.
 */
export function renderTableHeaderMainAndMore(
  main: CardButtonSchema | null | undefined,
  moreMenu: ReactElement | null | undefined,
): ReactElement | null {
  if (!main) {
    return moreMenu || null;
  }

  if (!moreMenu) {
    return renderTableHeaderMainButton(main);
  }

  return (
    <div
      key="model-table-main-and-more"
      data-testid="model-table-main-and-more"
      className={TABLE_HEADER_MAIN_AND_MORE_CLASS_NAME}
    >
      {renderTableHeaderMainButton(main)}
      {moreMenu}
    </div>
  );
}

/*
 * A table header's buttons as a card takes them, for a table without a
 * search: the main button in sight and the rest behind the ⋯ - which is
 * where a model table keeps Refresh and Filter. A table a page builds itself
 * hands its header buttons through this, so they are never drawn as loose
 * icons beside the title.
 */
export function getTableHeaderButtons(
  buttons: Array<CardButtonSchema | ReactElement>,
  options?: TableHeaderMoreMenuOptions,
): Array<ReactElement> {
  const { main, rest }: TableHeaderButtonSplit =
    splitTableHeaderButtons(buttons);
  const composed: Array<ReactElement> = [];

  if (main) {
    composed.push(renderTableHeaderMainButton(main));
  }

  const moreMenu: ReactElement | null = renderTableHeaderMoreMenu(
    rest,
    options,
  );

  if (moreMenu) {
    composed.push(moreMenu);
  }

  return composed;
}

interface TableSearchShortcutEntry {
  openSearchRef: React.MutableRefObject<() => void>;
  anchorRef?: React.RefObject<HTMLElement | null> | undefined;
}

const activeTableSearchShortcuts: Array<TableSearchShortcutEntry> = [];

function isSearchAnchorHidden(element: HTMLElement): boolean {
  if (!element.isConnected) {
    return true;
  }

  if (element.closest("[hidden]") !== null) {
    return true;
  }

  if (typeof window !== "undefined" && window.getComputedStyle) {
    const style: CSSStyleDeclaration = window.getComputedStyle(element);

    if (style.display === "none" || style.visibility === "hidden") {
      return true;
    }
  }

  if (
    typeof element.checkVisibility === "function" &&
    !element.checkVisibility()
  ) {
    return true;
  }

  return false;
}

function pickTableSearchShortcutWinner(): TableSearchShortcutEntry | null {
  if (activeTableSearchShortcuts.length === 0) {
    return null;
  }

  const activeElement: Element | null =
    typeof document !== "undefined" ? document.activeElement : null;
  const viewportHeight: number =
    typeof window !== "undefined"
      ? window.innerHeight || document.documentElement.clientHeight || 0
      : 0;
  const viewportWidth: number =
    typeof window !== "undefined"
      ? window.innerWidth || document.documentElement.clientWidth || 0
      : 0;

  let bestEntry: TableSearchShortcutEntry | null = null;
  let bestTier: number = Number.POSITIVE_INFINITY;
  let bestDistance: number = Number.POSITIVE_INFINITY;

  for (const entry of activeTableSearchShortcuts) {
    const anchor: HTMLElement | null = entry.anchorRef?.current || null;

    if (anchor) {
      if (isSearchAnchorHidden(anchor)) {
        continue;
      }

      if (activeElement && anchor.contains(activeElement)) {
        return entry;
      }

      const rect: DOMRect = anchor.getBoundingClientRect();
      const hasLayout: boolean =
        rect.width > 0 ||
        rect.height > 0 ||
        rect.top !== 0 ||
        rect.bottom !== 0;

      if (hasLayout && viewportHeight > 0 && viewportWidth > 0) {
        const isInViewport: boolean =
          rect.bottom > 0 &&
          rect.top < viewportHeight &&
          rect.right > 0 &&
          rect.left < viewportWidth;

        const tier: number = isInViewport ? 0 : 1;
        const distance: number = isInViewport
          ? Math.max(0, rect.top)
          : rect.bottom <= 0
            ? -rect.bottom
            : rect.top - viewportHeight;

        if (tier < bestTier || (tier === bestTier && distance < bestDistance)) {
          bestEntry = entry;
          bestTier = tier;
          bestDistance = distance;
        }

        continue;
      }
    }

    if (2 < bestTier) {
      bestEntry = entry;
      bestTier = 2;
      bestDistance = 0;
    }
  }

  return bestEntry;
}

function handleTableSearchShortcutKeyDown(event: KeyboardEvent): void {
  if (
    event.key !== "/" ||
    event.isComposing ||
    shouldIgnoreGlobalKeyPress(event) ||
    hasOpenModalDialog(document)
  ) {
    return;
  }

  const winner: TableSearchShortcutEntry | null =
    pickTableSearchShortcutWinner();

  if (!winner) {
    return;
  }

  event.preventDefault();
  winner.openSearchRef.current();
}

/*
 * "/" opens a table's search and focuses it - the same affordance as GitHub
 * and Linear. Not while the reader is typing in another input, textarea,
 * select, or editable region, nor behind an open modal dialog. When several
 * tables are mounted on one page, only the first visible in-viewport table
 * claims the keypress so every table does not expand at once.
 */
export function useTableHeaderSearchShortcut(
  isEnabled: boolean,
  openSearch: () => void,
  anchorRef?: React.RefObject<HTMLElement | null> | undefined,
): void {
  const openSearchRef: React.MutableRefObject<() => void> =
    useRef<() => void>(openSearch);

  openSearchRef.current = openSearch;

  useEffect(() => {
    if (!isEnabled) {
      return undefined;
    }

    const entry: TableSearchShortcutEntry = {
      openSearchRef: openSearchRef,
      anchorRef: anchorRef,
    };

    const wasEmpty: boolean = activeTableSearchShortcuts.length === 0;
    activeTableSearchShortcuts.push(entry);

    if (wasEmpty) {
      document.addEventListener("keydown", handleTableSearchShortcutKeyDown);
    }

    return () => {
      const index: number = activeTableSearchShortcuts.indexOf(entry);

      if (index !== -1) {
        activeTableSearchShortcuts.splice(index, 1);
      }

      if (activeTableSearchShortcuts.length === 0) {
        document.removeEventListener(
          "keydown",
          handleTableSearchShortcutKeyDown,
        );
      }
    };
  }, [isEnabled, anchorRef]);
}

export interface TableHeaderSearchSlotProps {
  // Opened: the search control shows; folded: the "Search… /" pill does.
  isOpen: boolean;
  // The pill was clicked.
  onOpen: () => void;
  // The opened search control. It sets the slot's height.
  children: ReactNode;
  // The slot's width while opened. Defaults to TABLE_HEADER_OPEN_SEARCH_CLASS_NAME.
  openClassName?: string | undefined;
  dataTestId?: string | undefined;
}

/*
 * A table's search in its header - a compact pill that says "Search…  /"
 * until it is used, grown into the full search bar when it is. Always
 * advertising itself (rather than starting as a tiny icon) reads as a more
 * polished search affordance, in line with Stripe / Linear / GitHub.
 *
 * Both states stay mounted: the change is purely CSS, so the input keeps
 * its focus and a dropdown under it keeps its open state.
 */
export const TableHeaderSearchSlot: FunctionComponent<
  TableHeaderSearchSlotProps
> = (props: TableHeaderSearchSlotProps): ReactElement => {
  const { translateString } = useTranslateValue();
  const tx: (value: string) => string = (value: string): string => {
    return translateString(value) ?? value;
  };

  return (
    <div
      data-testid={props.dataTestId || "model-table-search-slot"}
      className={`relative max-w-full shrink-0 transition-[width] duration-300 ease-out ${
        props.isOpen
          ? props.openClassName || TABLE_HEADER_OPEN_SEARCH_CLASS_NAME
          : TABLE_HEADER_SEARCH_CLASS_NAME
      }`}
    >
      {/* Trigger (folded state) */}
      <button
        type="button"
        onClick={props.onOpen}
        title={tx("Search (/)")}
        aria-label={tx("Open search")}
        tabIndex={props.isOpen ? -1 : 0}
        className={`absolute inset-0 inline-flex items-center gap-2 rounded-md border bg-white px-3 text-sm shadow-sm transition-all duration-200 ease-out ${TABLE_HEADER_SEARCH_PILL_FOCUS_CLASS_NAME} ${
          props.isOpen
            ? "pointer-events-none border-gray-200 opacity-0"
            : "border-gray-200 opacity-100 hover:border-gray-300 hover:bg-gray-50"
        }`}
      >
        <Icon
          icon={IconProp.Search}
          className="h-4 w-4 flex-none text-gray-400"
        />
        <span className="flex-1 truncate text-left text-gray-400">
          {tx("Search…")}
        </span>
        <kbd className={TABLE_HEADER_SEARCH_KEY_HINT_CLASS_NAME}>/</kbd>
      </button>

      {/* The opened search control */}
      <div
        className={`transition-opacity duration-200 ease-out ${
          props.isOpen
            ? "opacity-100 delay-150"
            : "pointer-events-none opacity-0"
        }`}
      >
        {props.children}
      </div>
    </div>
  );
};

export const TABLE_HEADER_FILTERS_APPLIED: PluralTemplate = {
  one: "Filter: {{count}} applied",
  other: "Filter: {{count}} applied",
};

export interface TableHeaderFilterButtonProps {
  activeCount: number;
  onClick: () => void;
  isOpen?: boolean | undefined;
  isLoading?: boolean | undefined;
  dataTestId?: string | undefined;
}

/*
 * First-class Filter button on the primary table toolbar beside Search.
 * Shares the exact 38px frame and focus ring with Saved Views and Create,
 * and shows an active filter count badge whenever filters are applied.
 */
export const TableHeaderFilterButton: FunctionComponent<
  TableHeaderFilterButtonProps
> = (props: TableHeaderFilterButtonProps): ReactElement => {
  const translator: Translator = useTranslator();
  const filterText: string = translator.translateText("Filter") || "Filter";
  const hasActiveFilters: boolean = props.activeCount > 0;
  const accessibleLabel: string = hasActiveFilters
    ? translator.translatePlural(
        TABLE_HEADER_FILTERS_APPLIED,
        props.activeCount,
      )
    : filterText;

  const restingToneClassName: string = hasActiveFilters
    ? "border-indigo-200 bg-indigo-50 text-indigo-700"
    : "border-gray-200 bg-white text-gray-700";

  const hoverToneClassName: string = hasActiveFilters
    ? "hover:border-indigo-300 hover:bg-indigo-100"
    : "hover:border-gray-300 hover:bg-gray-50";

  const stateClassName: string = getHandDrawnButtonStateClassName({
    isBusy: props.isLoading,
    hoverClassName: hoverToneClassName,
  });

  return (
    <button
      type="button"
      onClick={() => {
        if (props.isLoading) {
          return;
        }
        props.onClick();
      }}
      disabled={props.isLoading}
      aria-label={accessibleLabel}
      aria-expanded={props.isOpen}
      title={accessibleLabel}
      data-filters-applied={hasActiveFilters ? "true" : undefined}
      data-testid={props.dataTestId || "model-table-filter-button"}
      className={`inline-flex items-center gap-2 rounded-md border px-3 py-2 text-sm font-medium shadow-sm transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-1 ${
        props.isLoading ? "" : "cursor-pointer"
      } ${restingToneClassName} ${stateClassName}`}
    >
      <Icon
        icon={IconProp.Filter}
        className={`h-4 w-4 flex-none ${
          hasActiveFilters ? "text-indigo-500" : "text-gray-400"
        }`}
      />
      <span className="whitespace-nowrap">{filterText}</span>
      {hasActiveFilters && (
        <span data-testid="model-table-filter-count" aria-hidden="true">
          <Pill
            isDotHidden={true}
            tone={PillTone.Info}
            size={PillSize.Normal}
            text={translator.formatNumber(props.activeCount)}
            isUserContent={true}
            style={{
              padding: "1px 6px",
              fontSize: "12px",
              lineHeight: "16px",
            }}
          />
        </span>
      )}
    </button>
  );
};

export interface TableHeaderToolbarProps {
  // The search slot (TableHeaderSearchSlot), first in the row.
  search?: ReactNode | undefined;
  isSearchOpen?: boolean | undefined;
  /*
   * A model table folds its buttons away while its search is open, to give
   * the bar the room. A table whose header holds a picker the reader needs
   * while searching - a list's time range - keeps them beside it.
   */
  keepButtonsWhileSearching?: boolean | undefined;
  // The rest of the row: saved views, a picker, the main button, the ⋯.
  children?: ReactNode;
  dataTestId?: string | undefined;
}

/*
 * One row while it fits; in a narrow card (a phone, or beside a product's
 * side menu) the buttons wrap under the search, at the right edge, instead
 * of the row running off the card's left edge.
 *
 * On a phone the row takes the card's width, and the search the whole of its
 * line (TABLE_HEADER_SEARCH_CLASS_NAME). It is handed to Card as one of its
 * buttons; Card's toolbar header lets it fill a phone's line because it says
 * so (data-toolbar-fill, CARD_HEADER_TOOLBAR_FILL_ATTRIBUTE).
 */
export const TableHeaderToolbar: FunctionComponent<TableHeaderToolbarProps> = (
  props: TableHeaderToolbarProps,
): ReactElement => {
  const isFolded: boolean =
    Boolean(props.isSearchOpen) && !props.keepButtonsWhileSearching;

  return (
    <div
      data-testid={props.dataTestId || "model-table-header-toolbar"}
      data-toolbar-fill="true"
      className={TABLE_HEADER_TOOLBAR_CLASS_NAME}
    >
      {props.search}

      {/*
       * Buttons that collapse when the bar expands. We avoid
       * `overflow-hidden` here — the MoreMenu dropdown is an absolutely
       * positioned child of one of these buttons and would otherwise get
       * clipped by an `overflow-hidden` ancestor, leaving the user with an
       * apparent "no menu appears" bug when they click ⋯. The wrapper is
       * hidden via opacity + pointer-events instead, and its width
       * collapses by setting both `max-width` and `gap` to 0 so the search
       * slot to the left can grow into the freed space. With no buttons
       * it is not drawn at all (TABLE_HEADER_BUTTONS_BOX_CLASS_NAME).
       */}
      <div
        className={`${TABLE_HEADER_BUTTONS_BOX_CLASS_NAME} ${
          isFolded
            ? TABLE_HEADER_FOLDED_BUTTONS_CLASS_NAME
            : TABLE_HEADER_BUTTONS_CLASS_NAME
        }`}
        aria-hidden={isFolded}
      >
        {props.children}
      </div>
    </div>
  );
};
