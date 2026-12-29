import Timezone from "../../../Types/Timezone";
import TableSkeleton from "../Skeleton/TableSkeleton";
import React, {
  MutableRefObject,
  ReactElement,
  ReactNode,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import {
  hasOpenModalDialog,
  isTextEntryTarget,
  shouldIgnoreGlobalKeyPress,
} from "../../Utils/GlobalKeyboardShortcut";
import TelemetryKeyboardShortcutsHelp from "./components/TelemetryKeyboardShortcutsHelp";
import TelemetryLiveToggle from "./components/TelemetryLiveToggle";
import TelemetryLivePausedBanner from "./components/TelemetryLivePausedBanner";
import useTranslateValue from "../../Utils/Translation";
import { Translator, translatableTerm } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import API from "../../Utils/API/API";
import GenericObject from "../../../Types/GenericObject";
import BulkUpdateForm, {
  BulkActionButtonSchema,
  BulkUpdateBarLayout,
} from "../BulkUpdate/BulkUpdateForm";
import {
  EveryMatch,
  askBeforeActingAcrossPages,
} from "../BulkUpdate/BulkSelectAll";
import CheckboxElement from "../Checkbox/Checkbox";
import { TABLE_SELECTED_ROW_CLASS_NAME } from "../Table/TableLayout";
import {
  PageSelectionState,
  getPageSelectionState,
  isRowSelected,
  keepSelectedOnPage,
  refreshSelectedFromPage,
  setRowSelected,
} from "./TelemetryViewerSelection";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import {
  FacetData,
  FacetConfig,
  ActiveFilter,
  HistogramBucket,
  HistogramSeriesOption,
  LiveOptions,
  SearchHelpRow,
} from "./types";
import TelemetryTimeRangePicker from "./components/TelemetryTimeRangePicker";
import TelemetrySearchBar, {
  TelemetrySearchBarRef,
} from "./components/TelemetrySearchBar";
import TelemetryFacetSidebar from "./components/TelemetryFacetSidebar";
import { hasLockedTelemetryScope } from "./FacetVisibility";
import TelemetryActiveFilterChips from "./components/TelemetryActiveFilterChips";
import HashedAddressSearchNote from "./components/HashedAddressSearchNote";
import { TelemetrySignal } from "../../../Utils/Telemetry/LockedFilterSearch";
import TelemetryHistogram from "./components/TelemetryHistogram";
import TelemetryPagination from "./components/TelemetryPagination";
import TelemetryResultTotal from "./components/TelemetryResultTotal";
import ResultTotalUtil, {
  ResultTotal,
} from "../../Utils/Telemetry/ResultTotal";
import Icon from "../Icon/Icon";
import TelemetryLoadErrorMessage from "./components/TelemetryLoadErrorMessage";
import TelemetryLoadErrorUtil, {
  TelemetryLoadError,
} from "../../Utils/Telemetry/TelemetryLoadError";
import IconProp from "../../../Types/Icon/IconProp";
import useViewerTimeRangeZoom, {
  ViewerTimeRangeZoom,
} from "./useViewerTimeRangeZoom";
import { TimeRangeZoomProvider } from "../Charts/TimeRangeZoom/TimeRangeZoomContext";

/*
 * Bulk Actions on a telemetry list's rows (an exception's Resolve, Reopen,
 * Archive, Unarchive): a box at the start of each row, one over the rows
 * for every row on the page, and the bar a table shows over its rows while
 * some are ticked (BulkUpdateForm), with its menu of actions and its
 * progress and result dialog. A list pages, so a selection is the page's
 * rows a person ticked (TelemetryViewerSelection) - or, where the list
 * offers it (selectAllMatching), every row that matches its search.
 */
export interface TelemetryViewerBulk<T> {
  buttons: Array<BulkActionButtonSchema<T & GenericObject>>;
  // The rows' kind, in English: "Exception", "Exceptions".
  singularLabel: string;
  pluralLabel: string;
  // What makes a row the same row on the next read.
  getItemId: (item: T) => string;
  // How a row is named: its box's label, and the result dialog's lists.
  itemToString: (item: T) => string;
  // Told once an action ran: the list reads its rows again.
  onActionEnd?: (() => void) | undefined;
  /*
   * Every row that matches, not only the page's: once every row on the
   * page is ticked and the list's exact total says more rows match, the
   * header line offers them ("Select all 4,213 exceptions"). Left out, a
   * selection is the page's rows.
   */
  selectAllMatching?: TelemetryViewerSelectAllMatching<T> | undefined;
}

export interface TelemetryViewerSelectAllMatching<T> {
  /*
   * Reads every row that matches the list's search and filters, in the
   * list's order, up to the most one selection holds (BulkSelectAll's
   * readEveryMatch). Asked to stop - answering null - once a newer
   * selection, a cleared one or a changed search supersedes it.
   */
  read: (options: {
    isSuperseded: () => boolean;
  }) => Promise<EveryMatch<T> | null>;
  /*
   * What decides which rows match - the list's search, filters and window,
   * not its page or its order. A selection of every match is let go when it
   * changes.
   */
  matchKey: string;
}

export const TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID: string =
  "telemetry-viewer-select-page";
export const TELEMETRY_VIEWER_SELECT_ROW_TEST_ID: string =
  "telemetry-viewer-select-row";
export const TELEMETRY_VIEWER_SELECT_PAGE_WORDS_TEST_ID: string =
  "telemetry-viewer-select-page-words";
// A section's heading in the list (renderGroupHeading).
export const TELEMETRY_VIEWER_GROUP_HEADING_TEST_ID: string =
  "telemetry-viewer-group-heading";

/*
 * Where a row's box sits: at the row's start, level with the row's first
 * line. The row's own py-3 puts that 24px line 12px down, and the box
 * centres itself on a 24px line of its own, as a table's box does.
 */
export const TELEMETRY_VIEWER_ROW_BOX_CLASS_NAME: string =
  "flex-none pl-4 pt-3";

/*
 * The list's header line for Bulk Actions: the page's box at the start,
 * level with the rows' boxes, then its words - or, once rows are ticked,
 * how many and Bulk Actions (BulkUpdateForm's Row), whose end lines up with
 * the rows' ⋯ menus (a row's actions sit pr-2, sm:pr-3 from its end, as
 * the exceptions list draws them). One height either way, as tall as Bulk
 * Actions needs, so ticking the first row moves nothing.
 */
export const TELEMETRY_VIEWER_BULK_ROW_CLASS_NAME: string =
  "flex min-h-[2.75rem] items-center gap-3 border-b border-gray-100 py-1.5 pl-4 pr-2 sm:pr-3";

/*
 * Where the page's box sits on that line: level with its first line, the
 * 30px Bulk Actions takes - when the rest of the line wraps (a phone's
 * "Select all 4,213 exceptions" takes a line of its own) the box stays
 * beside the count, not halfway down the two lines.
 */
export const TELEMETRY_VIEWER_PAGE_BOX_SLOT_CLASS_NAME: string =
  "flex min-h-[1.875rem] min-w-0 items-center self-start";

export interface TelemetryViewerProps<T> {
  // -- Data --
  items: Array<T>;
  isLoading: boolean;
  /*
   * Why the list did not load, shown where the rows go with the toolbar and
   * filters left in place (issue #4707). A TelemetryLoadError tells a search
   * that took too long from any other failure; a plain message reads as a
   * failure.
   */
  error?: string | TelemetryLoadError | undefined;
  // Runs the list's read again from its error. Defaults to onRefresh.
  onRetry?: (() => void) | undefined;
  onRefresh?: (() => void) | undefined;
  emptyMessage?: string | undefined;
  /*
   * Replaces the default "No results / try adjusting filters" block when the
   * list comes back empty.
   *
   * For most signals the default is right: an empty list means the filters
   * are too narrow. For a signal that a project may not be SENDING at all,
   * it is usually wrong — the reader needs the setup guide, not an
   * invitation to widen a time range over data that does not exist. Takes
   * precedence over `emptyMessage`; nothing is rendered around it, so the
   * caller owns the whole empty area.
   */
  emptyContent?: ReactNode;

  // -- Layout --
  /*
   * Render one item row in the main list. Null draws no row: an item that
   * only stands for its section's heading (a metrics list's section none
   * of whose metrics reported), which renderGroupHeading draws.
   */
  renderRow: (item: T, index: number) => ReactElement | null;
  /** Unique key accessor per row (used for React keys). */
  getRowKey: (item: T, index: number) => string;
  /*
   * A heading drawn above a row that starts a section of the list (a cloud
   * resource's Traffic, Errors, Latency...), in the reader's language;
   * null for a row that does not. Its own list item, presentation only: a
   * screen reader reads it as the heading it is, and a row's selection and
   * keys are the row's alone. Unset: no headings.
   */
  renderGroupHeading?:
    | ((item: T, index: number) => ReactElement | null)
    | undefined;

  // -- Toolbar: search --
  searchValue: string;
  onSearchChange: (value: string) => void;
  // Search for `search`, or left out, for what the bar holds.
  onSearchSubmit: (search?: string) => void;
  searchPlaceholder?: string | undefined;
  searchSuggestions?: Array<string> | undefined;
  searchAttributeSuggestions?: Array<string> | undefined;
  searchValueSuggestions?: Record<string, Array<string>> | undefined;
  searchFieldAliasMap?: Record<string, string> | undefined;
  /*
   * Return `false` when the field is filtered via the raw search string
   * rather than a chip — the search bar then keeps the token in the input
   * and submits the search instead of clearing the token.
   */
  onSearchFieldValueSelect?:
    | ((fieldKey: string, value: string) => boolean | void)
    | undefined;
  onSearchFieldValueExclude?:
    | ((fieldKey: string, value: string) => boolean | void)
    | undefined;
  searchHelpRows?: Array<SearchHelpRow> | undefined;
  searchHelpCombinedExample?: string | undefined;
  searchBarRef?: React.Ref<TelemetrySearchBarRef> | undefined;
  searchAttributesLoading?: boolean | undefined;
  searchValuesLoading?: boolean | undefined;
  /*
   * The values of the `@key:` being typed could not be loaded (issue #4708):
   * the search bar's dropdown says so, with Try again.
   */
  searchValuesError?: TelemetryLoadError | undefined;
  onRetrySearchValues?: (() => void) | undefined;
  // The `@key:` lookup came back with no values: the dropdown says so.
  searchHasNoValues?: boolean | undefined;

  // -- Toolbar: time --
  timeRange: RangeStartAndEndDateTime;
  onTimeRangeChange: (value: RangeStartAndEndDateTime) => void;

  // -- Toolbar: live + actions --
  live?: LiveOptions | undefined;
  toolbarLeadingActions?: ReactNode;
  toolbarTrailingActions?: ReactNode;

  // -- Sidebar facets --
  showFacetSidebar?: boolean;
  facetData?: FacetData | undefined;
  facetConfigs?: Array<FacetConfig> | undefined;
  facetLoading?: boolean;
  /*
   * Facets whose counts the server stopped at the query time limit (the
   * facets endpoints' timedOutFacets), those it could not count for another
   * reason (failedFacets), and why the facets did not load at all. The
   * sidebar says so instead of "No values" or counts of 0; and which facets
   * were counted in the newest spans alone (sampledFacets).
   */
  timedOutFacets?: Array<string> | undefined;
  failedFacets?: Record<string, string> | undefined;
  sampledFacets?: Record<string, number> | undefined;
  facetError?: TelemetryLoadError | undefined;
  onRetryFacets?: (() => void) | undefined;
  /*
   * A facet value that is not filtering was clicked: add its chip. Called
   * only for such a value - a click on a checked or excluded value takes its
   * chips off through onRemoveFilter instead - so an explorer only ever adds
   * here, and adding a chip it already has should change nothing.
   */
  onFacetInclude?: ((facetKey: string, value: string) => void) | undefined;
  /*
   * Leave a facet value's rows out, dropping an include of it. Only an
   * explorer whose list, chart and counts can all leave a value out passes
   * this: without it the facet rows carry no exclude button.
   */
  onFacetExclude?: ((facetKey: string, value: string) => void) | undefined;
  /*
   * Called (debounced) when the user types in a server-searchable facet's
   * search box. Parent typically updates state and refetches facetData.
   */
  onFacetSearchChange?:
    | ((facetKey: string, searchText: string) => void)
    | undefined;

  // -- Active filters --
  activeFilters?: Array<ActiveFilter> | undefined;
  onRemoveFilter?: ((facetKey: string, value: string) => void) | undefined;
  onClearAllFilters?: (() => void) | undefined;
  /*
   * Which explorer this is — names the explorer in the locked chips'
   * tooltips. Forwarded to the chip list.
   */
  lockedFilterSignal?: TelemetrySignal | undefined;
  /*
   * Whether the facet sidebar lists only values found in the viewer's scope
   * (see getFacetValuesInScope). Defaults to "whenever a locked chip is
   * showing": a page pinned to one database, service or trace wants its
   * sidebar to describe that slice, not the project's catalog.
   */
  onlyShowFacetValuesInScope?: boolean | undefined;

  // -- Histogram --
  showHistogram?: boolean;
  histogramBuckets?: Array<HistogramBucket> | undefined;
  histogramSeries?: Array<HistogramSeriesOption> | undefined;
  histogramTitle?: string | undefined;
  histogramLoading?: boolean;
  // Why the chart did not load; it says so in its own card.
  histogramError?: TelemetryLoadError | undefined;
  onRetryHistogram?: (() => void) | undefined;
  /*
   * How much time one histogram bar covers, as the query that drew the bars
   * bucketed them. It is what lets a click on a bar open that bar's rows.
   */
  histogramBucketIntervalMs?: number | undefined;
  /*
   * The zone the histogram's day bars were cut in (the answer's
   * bucketTimezone, #7923).
   */
  histogramBucketTimezone?: Timezone | undefined;
  onHistogramTimeRangeSelect?:
    | ((startTime: Date, endTime: Date) => void)
    | undefined;
  // Extra controls in the histogram header (e.g. a chart-metric selector).
  histogramHeaderActions?: ReactNode;
  // Y-axis / tooltip value formatting (e.g. latency metrics in ms).
  histogramValueFormatter?: ((value: number) => string) | undefined;

  /*
   * When set, replaces the histogram + facet sidebar + list with the given
   * content (e.g. an analytics view). The toolbar, search bar, and active
   * filter chips stay, so the override content can consume the same filters.
   */
  mainContentOverride?: ReactNode;

  // -- Pagination --
  page: number;
  pageSize: number;
  /*
   * How many rows the query matches — or, for a list read from an analytics
   * endpoint, the lower bound that endpoint answers with (see `hasMore`).
   */
  totalCount: number;
  /*
   * Whether rows follow this page, for a list whose endpoint answers with
   * that instead of a total (the analytics list endpoints skip COUNT(*)).
   * Set, and with no exact `resultTotal`, the footer numbers the pages it
   * knows of and prints no "of N" and no last page.
   */
  hasMore?: boolean | undefined;
  /*
   * The size of the whole result set, worked out apart from the list (see
   * UseResultTotal). Set, the list opens with it — "712,345 spans",
   * "Counting spans…" — and the footer numbers its pages once it is exact.
   */
  resultTotal?: ResultTotal | undefined;
  pageSizeOptions?: Array<number> | undefined;
  onPageChange: (page: number) => void;
  onPageSizeChange: (size: number) => void;
  itemLabel?: string | undefined;

  // -- Detail panel overlay (rendered by caller above everything) --
  detailPanel?: ReactNode;
  /*
   * Optional pinned detail panel rendered inside the list card above the
   * rows (e.g. when a live poll pushes an inspected span off page 1 so the
   * panel never slams shut mid-read).
   */
  pinnedDetailContent?: ReactNode;
  // Whether the user currently has a row details panel open (for live auto-pause).
  isInspecting?: boolean | undefined;

  // -- Bulk Actions on the page's rows; left out, the rows have no boxes --
  bulk?: TelemetryViewerBulk<T> | undefined;

  /*
   * Optional column header bar rendered inside the list card directly above
   * the scrollable rows (e.g. sortable Duration / Time columns in the traces
   * explorer). Shown whenever the list has rows and no error, and stays pinned
   * above the scroll container so column labels and sort arrows remain visible
   * while scrolling through rows.
   */
  listHeader?: ReactNode | undefined;

  /*
   * The addresses the search also matched by the project's IP Address Hash
   * token (#10418): the results say so, once, above them
   * (HashedAddressSearchNote). Empty or left out, nothing is said.
   */
  hashedAddresses?: Array<string> | undefined;
}

const DEFAULT_PAGE_SIZE_OPTIONS: Array<number> = [25, 50, 100, 200];

const PRESSABLE_CONTROL_SELECTOR: string =
  "button, a[href], [role='button'], [role='link'], [role='tab'], [role='menuitem'], [role='option'], [role='checkbox'], [role='switch'], summary";

function isPressableTarget(target: EventTarget | null): boolean {
  return (
    target instanceof Element &&
    target.closest(PRESSABLE_CONTROL_SELECTOR) !== null
  );
}

export const TELEMETRY_VIEWER_TOOLBAR_TEST_ID: string =
  "telemetry-viewer-toolbar";
export const TELEMETRY_VIEWER_SEARCH_TEST_ID: string =
  "telemetry-viewer-search";
export const TELEMETRY_VIEWER_FILTERS_TOGGLE_TEST_ID: string =
  "telemetry-viewer-filters-toggle";
export const TELEMETRY_VIEWER_MAIN_AREA_TEST_ID: string =
  "telemetry-viewer-main-area";
export const TELEMETRY_VIEWER_LIST_TEST_ID: string = "telemetry-viewer-list";

function TelemetryViewerInner<T>(props: TelemetryViewerProps<T>): ReactElement {
  const { translateString, translateTemplate } = useTranslateValue();

  /*
   * The rows ticked for Bulk Actions, kept to the page as it is read again
   * (TelemetryViewerSelection): a row read again carries its new state - so
   * the menu offers what it can take now - and one that left the page
   * leaves the selection, on the read that took it away. While an action
   * runs the selection stands still: the run and its dialog hold the rows
   * it started with, whatever is read meanwhile.
   */
  const [selectedItems, setSelectedItems] = useState<Array<T>>([]);
  const [isBulkActionRunning, setIsBulkActionRunning] =
    useState<boolean>(false);
  const bulk: TelemetryViewerBulk<T> | undefined = props.bulk;
  const translator: Translator = useTranslator();

  /*
   * A selection of every row that matches (bulk.selectAllMatching): how many
   * match, and whether the selection stopped at the most it holds. Null
   * while the selection is the page's ticked rows.
   */
  const [everyMatch, setEveryMatch] = useState<{
    totalCount: number;
    isTruncated: boolean;
  } | null>(null);
  const [isReadingEveryMatch, setIsReadingEveryMatch] =
    useState<boolean>(false);
  const [everyMatchError, setEveryMatchError] = useState<string>("");

  /*
   * Which read of every match is the current one: a newer read, a cleared
   * selection or a changed search moves it on, and a read it no longer
   * names stops and changes nothing.
   */
  const everyMatchReadRef: MutableRefObject<number> = useRef<number>(0);

  const shownSelection: Array<T> =
    bulk && !isBulkActionRunning
      ? everyMatch
        ? refreshSelectedFromPage(selectedItems, props.items, bulk.getItemId)
        : keepSelectedOnPage(selectedItems, props.items, bulk.getItemId)
      : selectedItems;

  useEffect(() => {
    if (!bulk || isBulkActionRunning) {
      return;
    }

    setSelectedItems((selected: Array<T>): Array<T> => {
      return everyMatch
        ? refreshSelectedFromPage(selected, props.items, bulk.getItemId)
        : keepSelectedOnPage(selected, props.items, bulk.getItemId);
    });
  }, [props.items, isBulkActionRunning, everyMatch]);

  /*
   * The search, the filters or the window changed: a selection of every
   * match no longer describes what matches, and a read of it still going
   * on is out of date. What is left is the page's ticked rows, kept to the
   * page as any selection of them is.
   */
  const matchKey: string | undefined = bulk?.selectAllMatching?.matchKey;
  const previousMatchKeyRef: MutableRefObject<string | undefined> = useRef<
    string | undefined
  >(matchKey);

  useEffect(() => {
    if (previousMatchKeyRef.current === matchKey) {
      return;
    }

    previousMatchKeyRef.current = matchKey;
    everyMatchReadRef.current++;
    setIsReadingEveryMatch(false);
    setEveryMatchError("");

    if (!everyMatch) {
      return;
    }

    setEveryMatch(null);

    if (bulk && !isBulkActionRunning) {
      setSelectedItems((selected: Array<T>): Array<T> => {
        return keepSelectedOnPage(selected, props.items, bulk.getItemId);
      });
    }
  }, [matchKey]);

  // Lets go of every selection, and of any read of every match going on.
  const clearSelection: () => void = (): void => {
    everyMatchReadRef.current++;
    setIsReadingEveryMatch(false);
    setEveryMatchError("");
    setEveryMatch(null);
    setSelectedItems([]);
  };

  /*
   * "Select all 4,213 exceptions": reads every match, and selects it once
   * the whole of it is read. A read that fails leaves the page's selection
   * as it was and says why, under the line, with the offer there to try
   * again.
   */
  const selectEveryMatch: () => Promise<void> = async (): Promise<void> => {
    const selectAll: TelemetryViewerSelectAllMatching<T> | undefined =
      bulk?.selectAllMatching;

    if (!selectAll) {
      return;
    }

    const read: number = ++everyMatchReadRef.current;
    const isSuperseded: () => boolean = (): boolean => {
      return read !== everyMatchReadRef.current;
    };

    setEveryMatchError("");
    setIsReadingEveryMatch(true);

    try {
      const match: EveryMatch<T> | null = await selectAll.read({
        isSuperseded: isSuperseded,
      });

      if (isSuperseded() || !match) {
        return;
      }

      setSelectedItems(match.items);
      setEveryMatch({
        totalCount: match.totalCount,
        isTruncated: match.isTruncated,
      });
    } catch (err) {
      if (!isSuperseded()) {
        setEveryMatchError(API.getFriendlyMessage(err));
      }
    } finally {
      if (!isSuperseded()) {
        setIsReadingEveryMatch(false);
      }
    }
  };

  const pageSelection: PageSelectionState = bulk
    ? getPageSelectionState(shownSelection, props.items, bulk.getItemId)
    : PageSelectionState.None;

  /*
   * What Bulk Actions offers. Over every match - rows the page does not
   * show - an action that asks nothing first, as a row's quick moves do,
   * asks before it changes them, naming how many.
   */
  const bulkButtons: Array<BulkActionButtonSchema<T & GenericObject>> = bulk
    ? everyMatch
      ? bulk.buttons.map(
          (
            button: BulkActionButtonSchema<T & GenericObject>,
          ): BulkActionButtonSchema<T & GenericObject> => {
            return askBeforeActingAcrossPages(button, {
              translator: translator,
              singularLabel: bulk.singularLabel,
              pluralLabel: bulk.pluralLabel,
            });
          },
        )
      : bulk.buttons
    : [];

  // The page's box: "Select all exceptions on this page".
  const pageBoxWords: string = bulk
    ? translateTemplate("Select all {{itemsName}} on this page", {
        itemsName: translatableTerm(bulk.pluralLabel, { inSentence: true }),
      })
    : "";
  const showFacets: boolean =
    (props.showFacetSidebar ?? true) &&
    props.facetConfigs !== undefined &&
    props.facetConfigs.length > 0;

  const showHistogram: boolean = props.showHistogram ?? true;

  const onlyShowFacetValuesInScope: boolean =
    props.onlyShowFacetValuesInScope ??
    hasLockedTelemetryScope(props.activeFilters);

  /*
   * Drag-zooming the histogram is a one-way trip on its own: it swaps the
   * window for a custom one and nothing remembers what the reader was
   * looking at. This keeps that window so a double-click on a chart, or
   * "Reset zoom" beside the picker, can hand it back. The same zoom is
   * offered to everything the viewer renders (see the provider below), so
   * a drag across the analytics chart retimes the viewer just like one
   * across the histogram. A viewer pinned to the window of a zoom offered
   * around it (a telemetry snapshot's primary explorer) follows that zoom
   * instead, so a drag here retimes everything that zoom does.
   */
  const viewerZoom: ViewerTimeRangeZoom = useViewerTimeRangeZoom({
    timeRange: props.timeRange,
    onTimeRangeSelect: props.onHistogramTimeRangeSelect,
    onTimeRangeChange: props.onTimeRangeChange,
  });

  /*
   * Below md there is no room for the facet sidebar beside the list: at phone
   * width it squeezed the list card to ~110px. There the sidebar stacks above
   * the list instead, folded behind a "Filters" toggle so the list stays the
   * first thing on screen. From md up the sidebar always shows and the toggle
   * is hidden, so this state only matters on small screens.
   */
  const [isFacetPanelOpen, setIsFacetPanelOpen] = useState<boolean>(false);
  const facetPanelId: string = useId();

  // Explorer-wide keyboard shortcuts & row focus state
  const viewerContainerRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null!);
  const internalSearchBarRef: MutableRefObject<TelemetrySearchBarRef | null> =
    useRef<TelemetrySearchBarRef | null>(null);
  const shortcutsButtonRef: MutableRefObject<HTMLButtonElement | null> =
    useRef<HTMLButtonElement | null>(null);
  const listScrollRef: MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const [focusedRowIndex, setFocusedRowIndex] = useState<number>(-1);
  const [showKeyboardShortcuts, setShowKeyboardShortcuts] =
    useState<boolean>(false);
  const [isScrolledAway, setIsScrolledAway] = useState<boolean>(false);

  const assignSearchBarRef: (instance: TelemetrySearchBarRef | null) => void =
    useCallback(
      (instance: TelemetrySearchBarRef | null): void => {
        internalSearchBarRef.current = instance;
        const callerRef: React.Ref<TelemetrySearchBarRef> | undefined =
          props.searchBarRef;
        if (!callerRef) {
          return;
        }
        if (typeof callerRef === "function") {
          callerRef(instance);
        } else {
          (
            callerRef as MutableRefObject<TelemetrySearchBarRef | null>
          ).current = instance;
        }
      },
      [props.searchBarRef],
    );

  // Reset row focus whenever the displayed items change.
  useEffect(() => {
    setFocusedRowIndex(-1);
  }, [props.items]);

  // Scroll the focused row into view when moving with j/k.
  useEffect(() => {
    if (focusedRowIndex < 0) {
      return;
    }

    const scrollFocused: () => void = (): void => {
      const focusedElement: Element | null =
        viewerContainerRef.current?.querySelector('li[data-focused="true"]') ||
        null;
      if (
        focusedElement &&
        typeof focusedElement.scrollIntoView === "function"
      ) {
        focusedElement.scrollIntoView({ block: "nearest" });
      }
    };

    if (typeof requestAnimationFrame === "function") {
      requestAnimationFrame(scrollFocused);
    } else {
      scrollFocused();
    }
  }, [focusedRowIndex]);

  // Auto-pause live tailing when the user scrolls away from the top of the list.
  const isLiveOn: boolean = Boolean(props.live?.isLive);
  const onScrollPauseChangeRef: MutableRefObject<
    ((isPaused: boolean) => void) | undefined
  > = useRef<((isPaused: boolean) => void) | undefined>(
    props.live?.onScrollPauseChange,
  );
  onScrollPauseChangeRef.current = props.live?.onScrollPauseChange;

  useEffect(() => {
    if (!isLiveOn) {
      setIsScrolledAway(false);
      onScrollPauseChangeRef.current?.(false);
      return;
    }

    const updateScrollState: () => void = (): void => {
      const container: HTMLDivElement | null = listScrollRef.current;
      const containerScrolled: boolean = Boolean(
        container && container.scrollTop > 24,
      );
      const pageScrolledPastList: boolean = Boolean(
        container &&
          typeof container.getBoundingClientRect === "function" &&
          container.getBoundingClientRect().top < -48 &&
          typeof window !== "undefined" &&
          window.scrollY > 48,
      );
      const nextScrolledAway: boolean =
        containerScrolled || pageScrolledPastList;

      setIsScrolledAway((prev: boolean): boolean => {
        if (prev !== nextScrolledAway) {
          onScrollPauseChangeRef.current?.(nextScrolledAway);
        }
        return nextScrolledAway;
      });
    };

    const container: HTMLDivElement | null = listScrollRef.current;
    container?.addEventListener("scroll", updateScrollState, { passive: true });
    window.addEventListener("scroll", updateScrollState, { passive: true });

    return () => {
      container?.removeEventListener("scroll", updateScrollState);
      window.removeEventListener("scroll", updateScrollState);
    };
  }, [isLiveOn]);

  const [localLiveResumeOverride, setLocalLiveResumeOverride] =
    useState<boolean>(false);

  useEffect(() => {
    if (!props.isInspecting && !isScrolledAway) {
      setLocalLiveResumeOverride(false);
    }
  }, [props.isInspecting, isScrolledAway]);

  const handleLiveResume: () => void = useCallback((): void => {
    setIsScrolledAway(false);
    setLocalLiveResumeOverride(true);
    onScrollPauseChangeRef.current?.(false);
    const container: HTMLDivElement | null = listScrollRef.current;
    if (container) {
      container.scrollTop = 0;
    }
    props.live?.onResume?.();
  }, [props.live]);

  const isEffectiveAutoPaused: boolean = Boolean(
    props.live?.isLive &&
      (props.live.isAutoPaused !== undefined
        ? props.live.isAutoPaused
        : !localLiveResumeOverride &&
          (Boolean(props.isInspecting) || isScrolledAway)),
  );

  // Explorer-wide keyboard shortcuts: /, Cmd/Ctrl+Enter, j/k, r, ?, Escape.
  useEffect(() => {
    const handleKeyDown: (e: KeyboardEvent) => void = (
      e: KeyboardEvent,
    ): void => {
      // Cmd/Ctrl+Enter submits the search even while the search bar is focused.
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
        if (hasOpenModalDialog(document)) {
          return;
        }
        const targetNode: Node | null = e.target as Node | null;
        const isInsideViewer: boolean = Boolean(
          targetNode && viewerContainerRef.current?.contains(targetNode),
        );
        if (!isTextEntryTarget(e.target) || isInsideViewer) {
          e.preventDefault();
          props.onSearchSubmit();
        }
        return;
      }

      if (e.key === "Escape") {
        if (showKeyboardShortcuts) {
          setShowKeyboardShortcuts(false);
          return;
        }
        if (focusedRowIndex >= 0) {
          setFocusedRowIndex(-1);
        }
        return;
      }

      if (shouldIgnoreGlobalKeyPress(e) || hasOpenModalDialog(document)) {
        return;
      }

      if (e.key === "/") {
        e.preventDefault();
        internalSearchBarRef.current?.focus();
        return;
      }

      if (e.key === "?") {
        e.preventDefault();
        setShowKeyboardShortcuts((prev: boolean): boolean => {
          return !prev;
        });
        return;
      }

      if (e.key === "r" && props.onRefresh) {
        e.preventDefault();
        props.onRefresh();
        return;
      }

      if (props.mainContentOverride || props.items.length === 0) {
        return;
      }

      if (e.key === "j") {
        e.preventDefault();
        setFocusedRowIndex((prev: number): number => {
          return Math.min(prev + 1, props.items.length - 1);
        });
        return;
      }

      if (e.key === "k") {
        e.preventDefault();
        setFocusedRowIndex((prev: number): number => {
          return Math.max(prev - 1, 0);
        });
        return;
      }

      if (
        e.key === "Enter" &&
        focusedRowIndex >= 0 &&
        focusedRowIndex < props.items.length &&
        !isPressableTarget(e.target)
      ) {
        const focusedLi: Element | null =
          viewerContainerRef.current?.querySelector(
            'li[data-focused="true"]',
          ) || null;
        const actionEl: HTMLElement | null =
          focusedLi?.querySelector('button:not([role="checkbox"]), a[href]') ||
          null;
        if (actionEl) {
          e.preventDefault();
          actionEl.click();
        }
      }
    };

    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [
    props.onSearchSubmit,
    props.onRefresh,
    props.mainContentOverride,
    props.items.length,
    focusedRowIndex,
    showKeyboardShortcuts,
  ]);

  const showFacetToggle: boolean = showFacets && !props.mainContentOverride;

  const rowsBeforePage: number = (Math.max(props.page, 1) - 1) * props.pageSize;
  const rowsThroughPage: number = rowsBeforePage + props.items.length;

  // The total the footer may number its pages by (see getPagingTotal).
  const exactTotalCount: number | undefined = ResultTotalUtil.getPagingTotal({
    resultTotal: props.resultTotal,
    hasMore: props.hasMore,
    totalCount: props.totalCount,
    rowCount: props.items.length,
    skip: rowsBeforePage,
  });

  const listError: TelemetryLoadError | undefined =
    typeof props.error === "string"
      ? props.error
        ? TelemetryLoadErrorUtil.fromMessage(props.error)
        : undefined
      : props.error;

  // Not over an empty list: its empty state already says there is nothing.
  const showResultTotal: boolean = Boolean(
    props.resultTotal && !listError && props.items.length > 0,
  );

  const viewer: ReactElement = (
    <div
      ref={viewerContainerRef}
      className="flex min-h-0 w-full flex-1 flex-col gap-3"
    >
      {/*
       * Toolbar. It wraps: a button that does not fit beside the search goes
       * onto a row of its own, with its words, never a bare icon (#9455).
       */}
      <div
        className="flex flex-wrap items-center gap-2"
        data-testid={TELEMETRY_VIEWER_TOOLBAR_TEST_ID}
      >
        {/*
         * Below md the search holds a 12rem basis, so the wrapping toolbar
         * gives it its own row (shared with the Filters toggle at most) and
         * does not squeeze it between the buttons. From md up it takes
         * whatever the buttons leave, but never less than 16rem: past that
         * the buttons wrap onto a row of their own. With flex-1 alone, a
         * toolbar with one more button (the Traces page's Create monitor)
         * squeezed the search to a few pixels in a 1024px window.
         */}
        <div
          className="min-w-0 flex-[1_1_12rem] md:flex-[1_1_16rem]"
          data-testid={TELEMETRY_VIEWER_SEARCH_TEST_ID}
        >
          <TelemetrySearchBar
            ref={assignSearchBarRef}
            value={props.searchValue}
            onChange={props.onSearchChange}
            onSubmit={props.onSearchSubmit}
            placeholder={props.searchPlaceholder}
            suggestions={props.searchSuggestions}
            attributeSuggestions={props.searchAttributeSuggestions}
            valueSuggestions={props.searchValueSuggestions}
            fieldAliasMap={props.searchFieldAliasMap}
            onFieldValueSelect={props.onSearchFieldValueSelect}
            onFieldValueExclude={props.onSearchFieldValueExclude}
            helpRows={props.searchHelpRows}
            helpCombinedExample={props.searchHelpCombinedExample}
            isAttributesLoading={props.searchAttributesLoading}
            isValuesLoading={props.searchValuesLoading}
            valuesError={props.searchValuesError}
            onRetryValues={props.onRetrySearchValues}
            hasNoValues={props.searchHasNoValues}
            isLoading={props.isLoading}
          />
        </div>

        {showFacetToggle && (
          <button
            type="button"
            className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1.5 text-xs font-medium shadow-sm transition-colors md:hidden ${
              isFacetPanelOpen
                ? "border-indigo-300 bg-indigo-50 text-indigo-700"
                : "border-gray-200 bg-white text-gray-700 hover:border-gray-300 hover:bg-gray-50"
            }`}
            aria-expanded={isFacetPanelOpen}
            aria-controls={facetPanelId}
            data-testid={TELEMETRY_VIEWER_FILTERS_TOGGLE_TEST_ID}
            onClick={() => {
              setIsFacetPanelOpen(!isFacetPanelOpen);
            }}
          >
            <Icon icon={IconProp.Filter} className="h-3.5 w-3.5" />
            <span>{translateString("Filters")}</span>
          </button>
        )}

        {props.toolbarLeadingActions}

        <TelemetryTimeRangePicker
          value={props.timeRange}
          onChange={viewerZoom.onTimeRangeChange || props.onTimeRangeChange}
          /*
           * A followed zoom's way back is shown by whoever offers it (an
           * event's telemetry card, beside its time picker): one Reset zoom
           * per zoom.
           */
          showResetZoom={!viewerZoom.followsEnclosingZoom}
        />

        {props.live && (
          <TelemetryLiveToggle
            {...props.live}
            isAutoPaused={isEffectiveAutoPaused}
          />
        )}

        {props.onRefresh && (
          <button
            type="button"
            className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50"
            onClick={props.onRefresh}
            title={translateString("Refresh")}
          >
            <Icon icon={IconProp.Refresh} className="h-3.5 w-3.5" />
            <span>{translateString("Refresh")}</span>
          </button>
        )}

        <div>
          <button
            ref={shortcutsButtonRef}
            type="button"
            className={`inline-flex items-center gap-1.5 rounded-md border px-2 py-1.5 text-xs font-medium shadow-sm transition-colors ${
              showKeyboardShortcuts
                ? "border-indigo-300 bg-indigo-50 text-indigo-700"
                : "border-gray-200 bg-white text-gray-700 hover:border-gray-300 hover:bg-gray-50"
            }`}
            onClick={() => {
              setShowKeyboardShortcuts((prev: boolean): boolean => {
                return !prev;
              });
            }}
            title={translateString("Keyboard shortcuts (?)")}
            aria-label={translateString("Keyboard shortcuts (?)")}
            aria-expanded={showKeyboardShortcuts}
            data-testid="telemetry-viewer-shortcuts-button"
          >
            <kbd className="inline-flex h-4 min-w-[1rem] items-center justify-center rounded border border-current px-0.5 font-mono text-xs font-semibold leading-none">
              ?
            </kbd>
          </button>
          {showKeyboardShortcuts && (
            <TelemetryKeyboardShortcutsHelp
              anchorRef={shortcutsButtonRef}
              hasRefresh={Boolean(props.onRefresh)}
              onClose={() => {
                setShowKeyboardShortcuts(false);
              }}
            />
          )}
        </div>

        {props.toolbarTrailingActions}
      </div>

      {/* Active filter chips */}
      {props.activeFilters && props.activeFilters.length > 0 && (
        <TelemetryActiveFilterChips
          filters={props.activeFilters}
          onRemove={(key: string, value: string) => {
            props.onRemoveFilter?.(key, value);
          }}
          onClearAll={() => {
            props.onClearAllFilters?.();
          }}
          signal={props.lockedFilterSignal}
        />
      )}

      {/* What the search matched by an address's hash token, once (#10418) */}
      {!listError && (
        <HashedAddressSearchNote addresses={props.hashedAddresses} />
      )}

      {/* Main content override (e.g. analytics view) */}
      {props.mainContentOverride}

      {/* Histogram */}
      {/*
       * When the list says the search could not finish, a chart that could
       * not either steps aside rather than say it again: one message, one
       * Try again.
       */}
      {!props.mainContentOverride &&
        showHistogram &&
        props.histogramBuckets &&
        props.histogramSeries &&
        !(listError && props.histogramError) && (
          <TelemetryHistogram
            buckets={props.histogramBuckets}
            isLoading={props.histogramLoading || false}
            error={props.histogramError}
            onRetry={props.onRetryHistogram}
            series={props.histogramSeries}
            title={props.histogramTitle}
            bucketIntervalMs={props.histogramBucketIntervalMs}
            bucketTimezone={props.histogramBucketTimezone}
            onTimeRangeSelect={viewerZoom.onTimeRangeSelect}
            onZoomOut={viewerZoom.onZoomOut}
            headerActions={props.histogramHeaderActions}
            valueFormatter={props.histogramValueFormatter}
          />
        )}

      {/*
       * Main area: facets + list. A column below md (the sidebar, when
       * opened, stacks above the list); side by side from md up.
       */}
      <div
        className={`flex min-h-0 flex-1 flex-col gap-3 md:flex-row ${
          props.mainContentOverride ? "hidden" : ""
        }`}
        data-testid={TELEMETRY_VIEWER_MAIN_AREA_TEST_ID}
      >
        {showFacets && (
          <TelemetryFacetSidebar
            id={facetPanelId}
            isCollapsedOnSmallScreens={!isFacetPanelOpen}
            facetData={props.facetData || {}}
            isLoading={props.facetLoading || false}
            timedOutFacets={props.timedOutFacets}
            failedFacets={props.failedFacets}
            sampledFacets={props.sampledFacets}
            facetError={props.facetError}
            onRetryFacets={props.onRetryFacets}
            showCountsNotice={!listError}
            facetConfigs={props.facetConfigs || []}
            activeFilters={props.activeFilters}
            onIncludeFilter={(key: string, value: string) => {
              props.onFacetInclude?.(key, value);
            }}
            onExcludeFilter={props.onFacetExclude}
            onRemoveFilter={(key: string, value: string) => {
              props.onRemoveFilter?.(key, value);
            }}
            onFacetSearchChange={props.onFacetSearchChange}
            onlyShowValuesInScope={onlyShowFacetValuesInScope}
          />
        )}

        <div
          className="flex min-w-0 flex-1 flex-col rounded-lg border border-gray-200 bg-white"
          data-testid={TELEMETRY_VIEWER_LIST_TEST_ID}
        >
          {isEffectiveAutoPaused && (
            <TelemetryLivePausedBanner
              onResume={
                props.live?.onResume ||
                props.live?.isAutoPaused === undefined ||
                isScrolledAway
                  ? handleLiveResume
                  : undefined
              }
            />
          )}

          {props.pinnedDetailContent}

          {showResultTotal && props.resultTotal && (
            <div className="border-b border-gray-100 px-4 py-2">
              <TelemetryResultTotal
                total={props.resultTotal}
                rowsThroughPage={rowsThroughPage}
                itemLabel={props.itemLabel}
              />
            </div>
          )}

          {listError && (
            <TelemetryLoadErrorMessage
              error={listError}
              subject="search"
              onRetry={props.onRetry || props.onRefresh}
            />
          )}

          {/*
           * Bulk Actions: one line over the rows. The page's box at its
           * start, level with the rows' boxes, and its words; once rows are
           * ticked, the rest of the line says how many, with a × to let go
           * of them, and offers Bulk Actions at its end (BulkUpdateForm's
           * Row) - the same menu, progress and result as a table's bar. The
           * page's box selects the page; once it is all ticked and the
           * list's exact total says more rows match, the line offers every
           * one of them (bulk.selectAllMatching). Drawn while a run goes
           * on whatever the list reads meanwhile: its dialog is here.
           */}
          {bulk &&
          !listError &&
          (props.items.length > 0 || isBulkActionRunning) ? (
            <div
              className={TELEMETRY_VIEWER_BULK_ROW_CLASS_NAME}
              data-testid="telemetry-viewer-bulk"
            >
              {/*
               * The box's words are its label, in the quiet type of the
               * list's own small print: a press on them ticks it too. Once
               * rows are ticked the count takes their place, and the box
               * keeps its name for a screen reader.
               */}
              <div className={TELEMETRY_VIEWER_PAGE_BOX_SLOT_CLASS_NAME}>
                <CheckboxElement
                  dataTestId={TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID}
                  value={pageSelection === PageSelectionState.All}
                  isIndeterminate={pageSelection === PageSelectionState.Some}
                  ariaLabel={pageBoxWords}
                  isAriaLabelTranslated={true}
                  title={
                    shownSelection.length > 0 ? undefined : (
                      <span
                        className="cursor-pointer select-none text-xs font-normal text-gray-500"
                        data-testid={TELEMETRY_VIEWER_SELECT_PAGE_WORDS_TEST_ID}
                      >
                        {pageBoxWords}
                      </span>
                    )
                  }
                  outerDivClassName={
                    shownSelection.length > 0
                      ? "[&>div:last-child]:ml-0"
                      : undefined
                  }
                  onChange={(value: boolean) => {
                    if (!value) {
                      // Every row the selection holds, on this page or not.
                      clearSelection();
                      return;
                    }

                    setSelectedItems([...props.items]);
                  }}
                />
              </div>
              <BulkUpdateForm<T & GenericObject>
                layout={BulkUpdateBarLayout.Row}
                buttons={bulkButtons}
                selectedItems={shownSelection as Array<T & GenericObject>}
                isAllItemsSelected={Boolean(everyMatch)}
                onSelectAllClick={() => {
                  void selectEveryMatch();
                }}
                selectAllMatching={
                  bulk.selectAllMatching && exactTotalCount !== undefined
                    ? {
                        isPageSelected:
                          pageSelection === PageSelectionState.All,
                        matchingCount: exactTotalCount,
                      }
                    : undefined
                }
                isSelectingAllItems={isReadingEveryMatch}
                isSelectionTruncated={everyMatch?.isTruncated}
                totalMatchingItemsCount={everyMatch?.totalCount}
                errorMessage={everyMatchError || undefined}
                singularLabel={bulk.singularLabel}
                pluralLabel={bulk.pluralLabel}
                onClearSelectionClick={() => {
                  clearSelection();
                }}
                onActionStart={() => {
                  setIsBulkActionRunning(true);
                }}
                onActionEnd={() => {
                  setIsBulkActionRunning(false);
                  clearSelection();
                  bulk.onActionEnd?.();
                }}
                itemToString={(item: T & GenericObject): string => {
                  return bulk.itemToString(item);
                }}
              />
            </div>
          ) : (
            <></>
          )}

          {!listError && props.items.length > 0 && props.listHeader}

          {!listError && (
            <div ref={listScrollRef} className="min-h-0 flex-1 overflow-y-auto">
              {props.isLoading && props.items.length === 0 ? (
                <div className="flex h-48 items-center justify-center">
                  <TableSkeleton rows={4} hasHeader={false} />
                </div>
              ) : props.items.length === 0 ? (
                props.emptyContent !== undefined ? (
                  <>{props.emptyContent}</>
                ) : (
                  <div className="flex h-48 flex-col items-center justify-center gap-2 px-6 text-center">
                    <Icon
                      icon={IconProp.Search}
                      className="h-8 w-8 text-gray-300"
                    />
                    <p className="text-sm font-medium text-gray-500">
                      {translateString(props.emptyMessage || "No results")}
                    </p>
                    <p className="text-xs text-gray-500">
                      {translateString("Try adjusting filters or time range.")}
                    </p>
                  </div>
                )
              ) : (
                <ul className="divide-y divide-gray-100">
                  {props.items.map((item: T, index: number) => {
                    const heading: ReactElement | null =
                      props.renderGroupHeading
                        ? props.renderGroupHeading(item, index)
                        : null;
                    const headingItem: ReactElement | null = heading ? (
                      <li
                        key={`heading-${props.getRowKey(item, index)}`}
                        role="presentation"
                        data-testid={TELEMETRY_VIEWER_GROUP_HEADING_TEST_ID}
                      >
                        {heading}
                      </li>
                    ) : null;

                    if (!bulk) {
                      const row: ReactElement | null = props.renderRow(
                        item,
                        index,
                      );
                      const isRowFocused: boolean = focusedRowIndex === index;

                      return (
                        <React.Fragment key={props.getRowKey(item, index)}>
                          {headingItem}
                          {row ? (
                            <li
                              data-focused={isRowFocused ? "true" : undefined}
                              className={
                                isRowFocused
                                  ? "bg-indigo-50/40 ring-2 ring-inset ring-indigo-300"
                                  : undefined
                              }
                            >
                              {row}
                            </li>
                          ) : null}
                        </React.Fragment>
                      );
                    }

                    const bulkRow: ReactElement | null = props.renderRow(
                      item,
                      index,
                    );

                    // An item that draws no row has no box to tick either.
                    if (!bulkRow) {
                      return (
                        <React.Fragment key={props.getRowKey(item, index)}>
                          {headingItem}
                        </React.Fragment>
                      );
                    }

                    /*
                     * The row's box at its start, level with its first
                     * line; the row itself, as the list draws it, beside.
                     * A ticked row keeps a table's ticked row's wash.
                     */
                    const isSelected: boolean = isRowSelected(
                      shownSelection,
                      item,
                      bulk.getItemId,
                    );

                    const isRowFocused: boolean = focusedRowIndex === index;

                    return (
                      <React.Fragment key={props.getRowKey(item, index)}>
                        {headingItem}
                        <li
                          className={`flex items-start${
                            isSelected
                              ? ` ${TABLE_SELECTED_ROW_CLASS_NAME}`
                              : ""
                          }${
                            isRowFocused
                              ? " bg-indigo-50/40 ring-2 ring-inset ring-indigo-300"
                              : ""
                          }`}
                          data-selected={isSelected ? "true" : "false"}
                          data-focused={isRowFocused ? "true" : undefined}
                        >
                          <div className={TELEMETRY_VIEWER_ROW_BOX_CLASS_NAME}>
                            <CheckboxElement
                              dataTestId={TELEMETRY_VIEWER_SELECT_ROW_TEST_ID}
                              value={isSelected}
                              ariaLabel={translateTemplate("Select {{name}}", {
                                name: bulk.itemToString(item),
                              })}
                              isAriaLabelTranslated={true}
                              outerDivClassName="[&>div:last-child]:ml-0"
                              onChange={(value: boolean) => {
                                /*
                                 * A row of every match unticked: the
                                 * selection is the page's ticked rows again,
                                 * as a mail list does - "all but one", over
                                 * rows out of sight, is not what the line
                                 * said it held.
                                 */
                                const isLeavingEveryMatch: boolean =
                                  Boolean(everyMatch) && !value;

                                if (isLeavingEveryMatch) {
                                  everyMatchReadRef.current++;
                                  setEveryMatch(null);
                                }

                                setSelectedItems(
                                  (selected: Array<T>): Array<T> => {
                                    const changed: Array<T> = setRowSelected(
                                      selected,
                                      item,
                                      value,
                                      bulk.getItemId,
                                    );

                                    return isLeavingEveryMatch
                                      ? keepSelectedOnPage(
                                          changed,
                                          props.items,
                                          bulk.getItemId,
                                        )
                                      : changed;
                                  },
                                );
                              }}
                            />
                          </div>
                          <div className="min-w-0 flex-1">{bulkRow}</div>
                        </li>
                      </React.Fragment>
                    );
                  })}
                </ul>
              )}
            </div>
          )}

          {/*
           * An exact total numbers every page. Without one the footer does
           * not print the endpoint's lower bound as if it were a total ("of
           * 51"): it numbers the pages it knows of. A first page that could
           * not load has none; a later one keeps the way back to those that
           * did.
           */}
          {(!listError || props.page > 1) && (
            <TelemetryPagination
              currentPage={props.page}
              totalItems={
                exactTotalCount === undefined
                  ? props.totalCount
                  : exactTotalCount
              }
              hasMore={
                exactTotalCount === undefined
                  ? props.hasMore ?? props.items.length >= props.pageSize
                  : undefined
              }
              itemsOnCurrentPage={
                props.resultTotal || props.hasMore !== undefined
                  ? props.items.length
                  : undefined
              }
              pageSize={props.pageSize}
              pageSizeOptions={
                props.pageSizeOptions || DEFAULT_PAGE_SIZE_OPTIONS
              }
              onPageChange={props.onPageChange}
              onPageSizeChange={props.onPageSizeChange}
              isDisabled={props.isLoading}
              isLoading={props.isLoading && props.items.length === 0}
              isError={Boolean(listError)}
              itemLabel={props.itemLabel}
            />
          )}
        </div>
      </div>

      {/* Detail panel overlay */}
      {props.detailPanel}
    </div>
  );

  /*
   * Every chart in the viewer zooms the viewer's own window: the histogram,
   * the analytics charts a host renders as mainContentOverride, and the
   * picker's "Reset zoom", which is how a keyboard user gets back out. It
   * also shadows any zoom a page around the viewer offers, since a drag
   * here is about this explorer's window, unless that zoom is over this
   * very window: the viewer then hands that zoom on (see
   * useViewerTimeRangeZoom). A host that cannot zoom (no select handler)
   * leaves whatever surrounds the viewer in place.
   */
  if (!viewerZoom.zoom) {
    return viewer;
  }

  return (
    <TimeRangeZoomProvider zoom={viewerZoom.zoom}>
      {viewer}
    </TimeRangeZoomProvider>
  );
}

// Generic functional component wrapper so TypeScript can infer <T>.
const TelemetryViewer: <T>(props: TelemetryViewerProps<T>) => ReactElement =
  TelemetryViewerInner as unknown as <T>(
    props: TelemetryViewerProps<T>,
  ) => ReactElement;

export default TelemetryViewer;
export type { TelemetrySearchBarRef } from "./components/TelemetrySearchBar";
