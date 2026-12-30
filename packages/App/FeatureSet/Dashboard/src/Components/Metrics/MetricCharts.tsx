import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import ReactDOM from "react-dom";
import OneUptimeDate from "Common/Types/Date";
import XAxisType from "Common/UI/Components/Charts/Types/XAxis/XAxisType";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import XAxisPrecision from "Common/UI/Components/Charts/Types/XAxis/XAxisPrecision";
import XAxisUtil from "Common/UI/Components/Charts/Utils/XAxis";
import AggregationInterval from "Common/Types/BaseDatabase/AggregationInterval";
import AggregationIntervalUtil from "Common/Types/BaseDatabase/AggregationIntervalUtil";
import ChartGroup, {
  Chart,
  ChartMetricInfo,
  ChartType,
} from "Common/UI/Components/Charts/ChartGroup/ChartGroup";
import { getChartRoom } from "Common/UI/Components/Charts/ChartGroup/ChartRoom";
import Dictionary from "Common/Types/Dictionary";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import { XAxisAggregateType } from "Common/UI/Components/Charts/Types/XAxis/XAxis";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import SeriesPoint from "Common/UI/Components/Charts/Types/SeriesPoints";
import MetricViewData from "Common/Types/Metrics/MetricViewData";
import MetricQueryConfigData, {
  ChartSeries,
  MetricChartType,
} from "Common/Types/Metrics/MetricQueryConfigData";
import MetricFormulaConfigData from "Common/Types/Metrics/MetricFormulaConfigData";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import YAxisType from "Common/UI/Components/Charts/Types/YAxis/YAxisType";
import {
  OwnScaleYAxis,
  SecondYAxis,
  ValueAxisFormatter,
  ValueAxisPrecision,
  YAxisPrecision,
} from "Common/UI/Components/Charts/Types/YAxis/YAxis";
import YScaleMaxMin from "Common/UI/Components/Charts/Types/YAxis/YAxisMaxMin";
import ChartCurve from "Common/UI/Components/Charts/Types/ChartCurve";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import ChartReferenceLineProps from "Common/UI/Components/Charts/Types/ReferenceLineProps";
import ChartTimeReferenceLineProps from "Common/UI/Components/Charts/Types/TimeReferenceLineProps";
import ChartReferenceRegionProps from "Common/UI/Components/Charts/Types/ReferenceRegionProps";
import ExemplarPoint from "Common/UI/Components/Charts/Types/ExemplarPoint";
import ValueFormatter, {
  ValueFormatterOptions,
} from "Common/Utils/ValueFormatter";
import {
  formatReaderNumber,
  inEnglishDates,
  writeFigureInLanguage,
} from "Common/Types/DateLanguage";
import {
  getUnitNameInLanguage,
  isTypedUnit,
} from "Common/UI/Components/Charts/Utils/UnitNames";
import {
  AvailableChartColorsKeys,
  ChartColorValue,
} from "Common/UI/Components/Charts/ChartLibrary/Utils/ChartColors";
import { LineChartPalette } from "Common/UI/Components/Charts/Line/LineChart";
import { AreaChartPalette } from "Common/UI/Components/Charts/Area/AreaChart";
import { BarChartPalette } from "Common/UI/Components/Charts/Bar/BarChart";
import getPerSecondPoints from "Common/Utils/Metrics/MetricPerSecond";
import MetricQueryServices from "Common/Utils/Metrics/MetricQueryServices";
import MetricQueryOverlay, {
  OverlayAxis,
  OverlayAxisReading,
  OverlayChartAxes,
  OverlayUnitFit,
  OverlayUnitReading,
} from "Common/Utils/Metrics/MetricQueryOverlay";
import MetricUtil, {
  DEFAULT_TOP_N_SERIES,
  SHOW_ALL_SERIES_TOP_N,
  sanitizeAttributeFilters,
} from "./Utils/Metrics";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import TelemetryQueryTimeRange from "Common/Utils/Telemetry/TelemetryQueryTimeRange";
import Navigation from "Common/UI/Utils/Navigation";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import {
  findDropdownOption,
  getTranslatedDropdownOption,
  readPickedDropdownValue,
} from "Common/UI/Components/Dropdown/DropdownChoices";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import IconProp from "Common/Types/Icon/IconProp";
import HintChip from "./HintChip";
import SeriesLegendLine, {
  getSeriesLegendName,
  SeriesDot,
  SeriesLegendEntry,
} from "./SeriesLegendLine";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import useComponentOutsideClick from "Common/UI/Types/UseComponentOutsideClick";
import {
  ChartTimeRangeZoomContextValue,
  resolveChartTimeRangeZoom,
  useChartTimeRangeZoom,
} from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import { isSecondPressOfDoubleClick } from "Common/UI/Components/Charts/ChartLibrary/Utils/DoubleClick";
import {
  CrossSignalQueryParams,
  MetricScopeFilterExtraction,
  buildExemplarLogsPivotParams,
  buildMetricExplorerPivotParams,
  extractScopeFiltersFromQueryConfigs,
  getExemplarTraceQueryParams,
  resolveServiceIdsByNames,
} from "../../Utils/MetricsCrossSignalPivot";
import {
  SeriesResourceTarget,
  SeriesScopedViewData,
  buildSeriesExceptionsPivotParams,
  getSeriesResourceTargets,
  resolveSeriesResourceModelId,
  scopeViewDataToSeries,
  splitSeriesNameIntoSegments,
} from "../../Utils/MetricSeriesInvestigation";
import MetricSeriesScope from "Common/Utils/Metrics/MetricSeriesScope";
import findMetricType from "Common/Utils/Metrics/FindMetricType";
import { PREVIOUS_PERIOD_SERIES_SUFFIX } from "Common/UI/Components/Charts/ChartLibrary/Utils/TooltipEntries";
import InvestigationDrawer from "../Telemetry/LazyInvestigationDrawer";
import ExplorerLink from "./Utils/ExplorerLink";
import {
  MetricChartThreshold,
  buildMetricChartThresholdLines,
} from "./Utils/MetricChartThresholds";
import TimeRange from "Common/Types/Time/TimeRange";
import {
  DictionaryEntryValue,
  getAppliedDictionaryFilterValue,
} from "Common/UI/Components/Dictionary/DictionaryFilterOperator";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import {
  composedValue,
  formatList,
  translatableTerm,
  translateTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getChartDescriptionText } from "./Utils/ChartDescription";
import {
  FILTER_SERIES_TEMPLATE,
  MORE_SERIES_TEMPLATE,
  SERIES_COUNT_TEMPLATE,
} from "./SeriesCounts";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import {
  getSeriesGroupValue,
  getSeriesNameForReader,
  isSeriesFoundBySearch,
  withSeriesNamesForReader,
} from "./SeriesNameForReader";
import { getUnsetText } from "../Dashboard/Components/DashboardWidgetFallbackWords";

export interface ComponentProps {
  metricViewData: MetricViewData;
  metricResults: Array<AggregatedResult>;
  metricTypes: Array<MetricType>;
  hideCard?: boolean | undefined;
  chartCssClass?: string | undefined;
  /*
   * Stretch each chart's value axis to take its warning and critical lines
   * in. Off by default: a threshold far above a dashboard's data must not
   * squeeze the data flat. A Metrics monitor's form turns it on, since its
   * red line is the value its rule is being given.
   */
  thresholdLinesExtendAxis?: boolean | undefined;
  /*
   * Lines a page draws for values that are not the queries' own: a
   * monitor's criteria thresholds, each on the chart of the query or
   * formula it compares (MetricChartThresholds). Drawn only, never saved.
   */
  thresholds?: Array<MetricChartThreshold> | undefined;
  /*
   * Keep a minimum plot height under hideCard (see ChartGroup's
   * minPlotHeight). Only for hosts whose panel can grow: a fixed-height
   * dashboard widget must leave it off, or the floor pushes the series
   * controls and the x-axis out of the widget.
   */
  minPlotHeight?: boolean | undefined;
  /*
   * Compact spacing and single-row legend bar for fixed-height dashboard
   * widgets that already supply their own card frame and padding.
   */
  isCompact?: boolean | undefined;
  /*
   * How tall the dashboard widget is that these charts share. A widget does
   * not grow, so in a short one the plot comes first (ChartRoom): the
   * series are one line under it, in place of their search, sort and chips.
   */
  widgetHeightInPx?: number | undefined;
  widgetWidthInPx?: number | undefined;
  // The widget says what its chart is already, right above it (ChartGroup).
  isTitledByWidget?: boolean | undefined;
  /*
   * A dashboard's chart: a unit that is not its metric's own was typed in
   * the widget's settings, and a word of theirs reads as typed (UnitNames).
   */
  areUnitsTyped?: boolean | undefined;
  /*
   * Called with the FULL replacement queryConfigs array when a chart
   * control changes query-level state (currently: the per-chart Top-N /
   * "Show all" controls writing `metricQueryData.topN`). Passing the
   * whole array lets one interaction update several queries (an overlay
   * panel spans many) in a single parent onChange, which also triggers
   * the parent's refetch. When absent, those controls fall back to
   * transient Top-N overrides applied on the next fetch (see
   * MetricUtil.setQueryTopNOverride).
   */
  onQueryConfigsChange?:
    | ((queryConfigs: Array<MetricQueryConfigData>) => void)
    | undefined;
  /*
   * Namespace for the transient Top-N overrides written when no
   * onQueryConfigsChange hook is wired. The override registry is
   * module-global and keyed by the query's stable key, which falls back
   * to `var-<metricVariable>` for id-less configs — without a scope, two
   * read-only widgets whose queries both use the default variable "a"
   * would read each other's overrides. Hosts that own an instance
   * identity (e.g. dashboard widgets → componentId) pass it here AND to
   * MetricUtil.fetchResults so writes and reads stay paired.
   */
  topNOverrideScope?: string | undefined;
  /*
   * Drag-to-zoom: when set, every panel's chart supports drag-selecting a
   * time range and calls back with the selected [start, end) window. The
   * host is expected to narrow its query window in response.
   */
  onTimeRangeSelect?: ((startTime: Date, endTime: Date) => void) | undefined;
  /*
   * Double-click-to-reset: the way back out of a zoom. Supplied only while
   * a reset is actually possible — the chart library slows single clicks
   * down to tell them apart from a double-click, so an always-on handler
   * would tax every bucket click on the page for nothing.
   */
  onTimeRangeReset?: (() => void) | undefined;
  /*
   * Time-anchored annotations rendered on EVERY panel (query and formula
   * charts alike): vertical event markers (e.g. incident/alert created)
   * and shaded regions (e.g. incident open windows).
   */
  timeReferenceLines?: Array<ChartTimeReferenceLineProps> | undefined;
  referenceRegions?: Array<ChartReferenceRegionProps> | undefined;
  /*
   * Per-series investigate menu on the legend chips: pivots to
   * logs/traces/exceptions and to the resource page (host/service/…) the
   * series is about, each scoped to that one series' group-by labels. On
   * by default; surfaces with no project session (public dashboards) or
   * where navigating away would lose unsaved state (dashboard edit mode)
   * pass false.
   */
  enableSeriesActions?: boolean | undefined;
  /*
   * An exemplar's click opens its menu - View trace, View logs - on by
   * default. A dashboard widget's live preview passes false (issue #6859):
   * it sits over a board being edited, and either would leave the page
   * with what is not saved yet. The exemplars are still drawn.
   */
  enableExemplarActions?: boolean | undefined;
  /*
   * Compare-to-previous-period overlays: results for the SAME queries
   * over the window shifted back by `compareOffsetMs`, index-aligned to
   * queryConfigs like metricResults. Rendered as dashed, faded ghost
   * lines behind each displayed series — never consuming Top-N slots,
   * legend chips, or tooltip cap slots.
   */
  metricResultsPrevious?: Array<AggregatedResult> | undefined;
  compareOffsetMs?: number | undefined;
  /*
   * Crosshair-sync channel shared with OTHER MetricCharts instances
   * (dashboards pass the dashboard id so hovering one widget highlights
   * the same instant on every widget). Absent → sync within this
   * instance's own panels only.
   */
  chartSyncId?: string | undefined;
  /*
   * The AggregationInterval the results were actually fetched with, when the
   * host pinned one. Charts plot server-side buckets, so this is the axis's
   * grid step — see getChartGridPrecision. Hosts that do not pin (they let
   * the server derive the interval from the window) can omit it; the same
   * derivation then runs here over the same window.
   */
  aggregationInterval?: AggregationInterval | undefined;
}

/*
 * How the per-series node list (the interactive legend below the chart) is
 * ranked and ordered. "peak" (the highest value the series reached over the
 * visible window) is the default so a spiking node — e.g. the one whose RAM
 * briefly maxed out — surfaces at the top of the list instead of being
 * buried in alphabetical order. This orders the node list only; the chart's
 * series keep a stable name order so line colors don't shuffle on refresh.
 */
type SeriesSortBy = "peak" | "avg" | "latest" | "name";

interface SeriesSortOption {
  key: SeriesSortBy;
  // Label shown in the sort dropdown.
  label: string;
  // Short label used in the "· ranked by …" status line.
  rankedByLabel: string;
}

const SERIES_SORT_OPTIONS: Array<SeriesSortOption> = [
  {
    key: "peak",
    label: "Peak",
    rankedByLabel: translationKey("ranked by peak value"),
  },
  {
    key: "avg",
    label: "Average",
    rankedByLabel: translationKey("ranked by average value"),
  },
  {
    key: "latest",
    label: "Latest",
    rankedByLabel: translationKey("ranked by latest value"),
  },
  {
    key: "name",
    label: "Name",
    rankedByLabel: translationKey("ranked by peak value"),
  },
];

// Choices offered by the per-chart Top-N series selector.
const TOP_N_CHOICES: Array<number> = [5, 10, 25, 50];

/*
 * A series chip's name and value, in the legend under a chart. Where the
 * chip is narrower than both, the name gives way first - it shrinks a
 * thousand times faster - down to its first letters (4ch); only then is the
 * value cut at its end. (A value that shrank less than once as fast, say
 * 0.01, would take only that share of what is missing once the name
 * stopped, and run under the chip's Investigate button.)
 */
export const SERIES_CHIP_NAME_CLASS_NAME: string =
  "min-w-[4ch] max-w-[240px] shrink-[1000] truncate";
export const SERIES_CHIP_VALUE_CLASS_NAME: string = "min-w-0 truncate";

/*
 * A chart's warning that an overlaid query's unit cannot be read on its
 * axis, which is in its first query's unit (MetricQueryOverlay).
 */
export const OVERLAY_UNIT_MISMATCH_TEST_ID: string =
  "metric-chart-overlay-unit-mismatch";

/*
 * On a chart with a second value axis (issue #10042): the unit of each axis,
 * above the series, and on each series' chip the axis it is drawn against.
 */
export const CHART_AXIS_UNIT_TEST_ID: string = "metric-chart-axis-unit";
export const SERIES_CHIP_AXIS_TEST_ID: string = "metric-chart-series-axis";

type SeriesValueStat = "peak" | "avg" | "latest";

/*
 * Numeric summary of a single series over the visible window. Returns null
 * when the series has no finite data points so callers can sort it last and
 * skip rendering a value for it.
 */
function computeSeriesStat(
  series: SeriesPoint,
  stat: SeriesValueStat,
): number | null {
  let sum: number = 0;
  let count: number = 0;
  let peak: number = Number.NEGATIVE_INFINITY;
  let latestValue: number | null = null;
  let latestX: number = Number.NEGATIVE_INFINITY;

  for (const point of series.data) {
    const y: number | null = Number.isFinite(point.y) ? point.y : null;
    if (y === null) {
      continue;
    }
    count++;
    sum += y;
    if (y > peak) {
      peak = y;
    }
    const xTime: number = point.x.getTime();
    if (xTime >= latestX) {
      latestX = xTime;
      latestValue = y;
    }
  }

  if (count === 0) {
    return null;
  }

  if (stat === "avg") {
    return sum / count;
  }
  if (stat === "latest") {
    return latestValue;
  }
  return peak;
}

// Natural-sort comparator for series names (cpu0 < cpu2 < cpu10).
function compareSeriesByName(a: SeriesPoint, b: SeriesPoint): number {
  return a.seriesName.localeCompare(b.seriesName, undefined, {
    numeric: true,
    sensitivity: "base",
  });
}

/*
 * Returns a new array of series ordered for display. Value modes sort
 * descending (highest first) so the node with the highest RAM/CPU/etc. is
 * at the top of the node list; series with no finite data sort last. Ties
 * (and the "name" mode) fall back to natural name order so equal series
 * keep a stable order between renders.
 *
 * Each series' stat is computed exactly once into a lookup map before
 * sorting (decorate–sort), rather than re-scanning a series' data points
 * inside the comparator — the comparator runs O(n log n) times and each
 * scan is O(datapoints), so caching keeps high-cardinality charts snappy.
 */
function sortSeriesForDisplay(
  series: Array<SeriesPoint>,
  sortBy: SeriesSortBy,
): Array<SeriesPoint> {
  if (sortBy === "name") {
    return series.slice().sort(compareSeriesByName);
  }

  const valueByName: Map<string, number | null> = new Map<
    string,
    number | null
  >();
  for (const s of series) {
    valueByName.set(s.seriesName, computeSeriesStat(s, sortBy));
  }

  return series.slice().sort((a: SeriesPoint, b: SeriesPoint) => {
    const aValue: number | null = valueByName.get(a.seriesName) ?? null;
    const bValue: number | null = valueByName.get(b.seriesName) ?? null;
    if (aValue === null && bValue === null) {
      return compareSeriesByName(a, b);
    }
    if (aValue === null) {
      return 1;
    }
    if (bValue === null) {
      return -1;
    }
    if (bValue !== aValue) {
      return bValue - aValue;
    }
    return compareSeriesByName(a, b);
  });
}

/*
 * Value stat used to rank series for the Top-N cut. Name sort still ranks
 * by peak so the most relevant nodes are the ones kept — only the node
 * list's order changes.
 */
function getRankingStat(sortBy: SeriesSortBy): SeriesValueStat {
  return sortBy === "name" ? "peak" : sortBy;
}

// Per-chart user controls for high-cardinality series charts.
interface SeriesControlsState {
  searchQuery: string;
  // Series the user has explicitly hidden via legend click.
  hiddenSeries: Set<string>;
  // When true, lift the Top-N cap and render every series.
  showAllSeries: boolean;
  // How the node list is ranked and ordered (defaults to peak value).
  sortBy: SeriesSortBy;
  /*
   * Local Top-N choice, used only when no onQueryConfigsChange hook is
   * wired (the choice then can't be persisted onto the query config, so
   * this keeps the selector and the display cap responsive while the
   * transient fetch override takes effect on the next fetch).
   */
  topNOverride: number | undefined;
}

const defaultSeriesControlsState: SeriesControlsState = {
  searchQuery: "",
  hiddenSeries: new Set<string>(),
  showAllSeries: false,
  sortBy: "peak",
  topNOverride: undefined,
};

/*
 * Returns the color palette used by the chart wrapper for the given
 * chart type. Keeping this mapping local-but-derived ensures the
 * legend chips always show the same color the chart actually renders,
 * even if a chart type is added without wiring colors here (falls
 * back to the Line palette).
 */
function getChartPalette(
  chartType: ChartType,
): Array<AvailableChartColorsKeys> {
  if (chartType === ChartType.AREA) {
    return AreaChartPalette;
  }
  if (chartType === ChartType.BAR) {
    return BarChartPalette;
  }
  return LineChartPalette;
}

/*
 * splitSeriesNameIntoSegments moved to Utils/MetricSeriesInvestigation so
 * the per-series investigate menu's label parsing and the color pins here
 * share one key-aware splitter.
 */

/*
 * Resolve the color for one series. Per-group pins win first: `colorsByGroup`
 * is keyed by the "key=value" segment the series renderer emits, matched via
 * the key-aware split above. Otherwise fall back to the effective palette by
 * position — `effectivePalette` already leads with the query's single `color`,
 * so a color-only query keeps its exact prior behavior. Used by both the
 * chart's colors array and the legend chips so they always agree.
 */
function resolveSeriesColor(
  seriesName: string,
  index: number,
  opts: {
    colorsByGroup: Record<string, string>;
    effectivePalette: Array<ChartColorValue>;
    groupByKeys: Array<string>;
  },
): ChartColorValue {
  const segments: Array<string> = splitSeriesNameIntoSegments(
    seriesName,
    opts.groupByKeys,
  );
  for (const segment of segments) {
    const pinned: string | undefined = opts.colorsByGroup[segment];
    if (pinned) {
      return pinned;
    }
  }
  return opts.effectivePalette[index % opts.effectivePalette.length]!;
}

// Maps a series' display name and position to its rendered color.
type SeriesColorResolver = (
  seriesName: string,
  index: number,
) => ChartColorValue;

/*
 * Stable identity for a query's chart panel and its per-chart UI state
 * (hidden series, search, Top-N, sort). Prefers the query's persistent
 * `id` (assigned at creation sites), then its metric variable — unique
 * within a view and stable across remove/reorder — then the metric name,
 * and only as a last resort the array position. Callers dedupe collisions
 * via a used-id set so two id-less queries on the same metric still get
 * distinct state buckets.
 */
function getStableQueryChartId(
  queryConfig: MetricQueryConfigData,
  index: number,
): string {
  if (queryConfig.id) {
    return `id-${queryConfig.id}`;
  }
  const metricVariable: string | undefined =
    queryConfig.metricAliasData?.metricVariable;
  if (metricVariable) {
    return `var-${metricVariable}`;
  }
  const metricName: string =
    queryConfig.metricQueryData.filterData.metricName?.toString() || "";
  return metricName ? `metric-${metricName}` : `query-${index}`;
}

function dedupeChartId(candidate: string, usedIds: Set<string>): string {
  let unique: string = candidate;
  let suffix: number = 2;
  while (usedIds.has(unique)) {
    unique = `${candidate}-${suffix}`;
    suffix++;
  }
  usedIds.add(unique);
  return unique;
}

/*
 * Approximate rendered size of the exemplar pivot menu, used to clamp its
 * fixed position so a dot near the viewport edge doesn't open a menu that
 * hangs off-screen.
 */
const EXEMPLAR_MENU_WIDTH_PX: number = 192;
const EXEMPLAR_MENU_HEIGHT_PX: number = 92;
const EXEMPLAR_MENU_VIEWPORT_MARGIN_PX: number = 8;

// One open exemplar pivot menu: the clicked dot and its anchor position.
interface ExemplarMenuState {
  exemplar: ExemplarPoint;
  position: { x: number; y: number };
}

/*
 * Approximate rendered size of the per-series investigate menu, used to
 * clamp its fixed position the same way the exemplar menu is clamped.
 */
const SERIES_MENU_WIDTH_PX: number = 260;

/*
 * Pinned bucket inspector card dimensions (viewport clamping, same
 * scheme as the pivot menus).
 */
const BUCKET_INSPECTOR_WIDTH_PX: number = 300;
const BUCKET_INSPECTOR_HEIGHT_PX: number = 340;
// At most this many series rows in the inspector; the rest summarize.
const BUCKET_INSPECTOR_MAX_ROWS: number = 8;
/*
 * A single bucket can be seconds wide — too narrow a window to find
 * correlated logs/traces in. Investigations open on at least this span,
 * centered on the clicked bucket.
 */
const MIN_INVESTIGATION_WINDOW_MS: number = 5 * 60 * 1000;
const SERIES_MENU_HEIGHT_PX: number = 280;

// One open per-series investigate menu.
interface SeriesMenuState {
  seriesName: string;
  /*
   * The owning panel's group-by keys (union across overlaid queries, or
   * the formula's group keys) — panel-accurate so a value containing
   * ", " can't be mis-split against an unrelated panel's keys.
   */
  groupByKeys: Array<string>;
  position: { x: number; y: number };
}

/*
 * Shared roving-focus keyboard handling for the fixed-position pivot
 * menus (exemplar + series): Escape closes, ArrowUp/ArrowDown cycle
 * through the menu items.
 */
function navigateMenuWithKeyboard(input: {
  event: React.KeyboardEvent<HTMLDivElement>;
  menuElement: HTMLElement | null;
  onClose: VoidFunction;
}): void {
  const { event, menuElement, onClose } = input;

  if (event.key === "Escape") {
    event.preventDefault();
    onClose();
    return;
  }

  if (event.key !== "ArrowDown" && event.key !== "ArrowUp") {
    return;
  }

  event.preventDefault();

  if (!menuElement) {
    return;
  }

  const items: Array<HTMLElement> = Array.from(
    menuElement.querySelectorAll<HTMLElement>('[role="menuitem"]'),
  );

  if (items.length === 0) {
    return;
  }

  const activeIndex: number = items.findIndex((item: HTMLElement) => {
    return item === document.activeElement;
  });
  const delta: number = event.key === "ArrowDown" ? 1 : -1;
  const nextIndex: number = (activeIndex + delta + items.length) % items.length;

  items[nextIndex]?.focus();
}

/*
 * Composite key for exemplar fetch/state: metric name + sanitized filters,
 * and the services the query reads for (issue #6266).
 */
function getExemplarStateKey(queryConfig: MetricQueryConfigData): string {
  const metricName: string =
    queryConfig.metricQueryData.filterData.metricName?.toString() || "";
  const sanitized: Dictionary<DictionaryEntryValue> | undefined =
    sanitizeAttributeFilters(
      queryConfig.metricQueryData.filterData.attributes as
        | Dictionary<DictionaryEntryValue>
        | undefined,
    );
  const serviceIds: Array<string> =
    MetricQueryServices.getServiceIds(queryConfig);
  return `${metricName}::${MetricUtil.serializeAttributeFiltersForKey(sanitized)}${
    serviceIds.length > 0 ? `::${serviceIds.join(",")}` : ""
  }`;
}

function getXAxisAggregationTypeForQuery(
  queryConfig: MetricQueryConfigData,
): XAxisAggregateType {
  const aggregationType: MetricsAggregationType | undefined = queryConfig
    .metricQueryData.filterData.aggegationType as
    | MetricsAggregationType
    | undefined;

  if (
    aggregationType === MetricsAggregationType.Sum ||
    aggregationType === MetricsAggregationType.Count
  ) {
    return XAxisAggregateType.Sum;
  }
  if (aggregationType === MetricsAggregationType.Max) {
    return XAxisAggregateType.Max;
  }
  if (aggregationType === MetricsAggregationType.Min) {
    return XAxisAggregateType.Min;
  }
  return XAxisAggregateType.Average;
}

function getChartTypeForConfig(
  chartType: MetricChartType | undefined,
): ChartType {
  if (chartType === MetricChartType.BAR) {
    return ChartType.BAR;
  }
  if (chartType === MetricChartType.LINE) {
    return ChartType.LINE;
  }
  return ChartType.AREA;
}

/*
 * Warning/critical threshold reference lines. Shared by query panels
 * (each overlaid query contributes its own thresholds, formatted in its
 * own display unit) and formula charts. With extendsDomain the value axis
 * stretches to take each line in (a monitor form's red line).
 */
export function buildThresholdReferenceLines(input: {
  warningThreshold?: number | undefined;
  criticalThreshold?: number | undefined;
  unit: string;
  formatterOptions?: ValueFormatterOptions | undefined;
  extendsDomain?: boolean | undefined;
}): Array<ChartReferenceLineProps> {
  const referenceLines: Array<ChartReferenceLineProps> = [];
  const axis: { extendsDomain?: boolean } = input.extendsDomain
    ? { extendsDomain: true }
    : {};

  if (input.warningThreshold !== undefined && input.warningThreshold !== null) {
    referenceLines.push({
      value: input.warningThreshold,
      label: translateTemplate("Warning: {{value}}", {
        value: ValueFormatter.formatValue(
          input.warningThreshold,
          input.unit,
          input.formatterOptions,
        ),
      }),
      color: "#f59e0b", // amber
      ...axis,
    });
  }

  if (
    input.criticalThreshold !== undefined &&
    input.criticalThreshold !== null
  ) {
    referenceLines.push({
      value: input.criticalThreshold,
      label: translateTemplate("Critical: {{value}}", {
        value: ValueFormatter.formatValue(
          input.criticalThreshold,
          input.unit,
          input.formatterOptions,
        ),
      }),
      color: "#ef4444", // red
      ...axis,
    });
  }

  return referenceLines;
}

/*
 * Build one query's chart series from its aggregated result: the
 * grouped-series splitter (explicit getSeries, or synthesized from
 * groupByAttributeKeys), the optional per-datapoint value transform, and
 * the optional per-second rate transform. Extracted so overlay panels can
 * build each member query's series independently before merging, and
 * exported so a test can draw a page's queries from an answer (#12507).
 */
export function buildQuerySeries(
  queryConfig: MetricQueryConfigData,
  result: AggregatedResult,
): Array<SeriesPoint> {
  const chartSeries: Array<SeriesPoint> = [];

  /*
   * If the user picked attribute keys to group by (e.g. host.name)
   * and no explicit getSeries was provided, synthesize one so the
   * chart splits rows into one line per unique label combination.
   * Without this, all groupByAttributeKeys series would collapse
   * onto a single line indistinguishable from whole-monitor mode.
   */
  const groupByAttributeKeys: Array<string> =
    queryConfig.metricQueryData.groupByAttributeKeys || [];

  const effectiveGetSeries:
    | ((data: AggregatedModel) => ChartSeries)
    | undefined = queryConfig.getSeries
    ? queryConfig.getSeries
    : groupByAttributeKeys.length > 0
      ? (item: AggregatedModel): ChartSeries => {
          const attributes: Record<string, unknown> =
            ((item as unknown as Dictionary<unknown>)["attributes"] as
              | Record<string, unknown>
              | undefined) || {};

          /*
           * A group whose attribute holds nothing is named "(unset)" on
           * every board: the name is what a color pin and the is-empty
           * filter match. Its reader reads it in their words
           * (SeriesNameForReader).
           */
          const parts: Array<string> = groupByAttributeKeys.map(
            (key: string) => {
              return `${key}=${getSeriesGroupValue(attributes[key])}`;
            },
          );

          return {
            title: parts.join(", "),
          };
        }
      : undefined;

  /*
   * Optional per-datapoint value transform (e.g. divide K8s CPU
   * cores by the node's allocatable CPU to get a true percentage).
   * Reads grouped attributes off the datapoint, so it must run
   * before the series points are built.
   */
  const transformPointValue: (item: AggregatedModel) => number = (
    item: AggregatedModel,
  ): number => {
    return queryConfig.transformValue
      ? queryConfig.transformValue(item.value, item)
      : item.value;
  };

  if (effectiveGetSeries) {
    for (const item of result.data) {
      const series: ChartSeries = effectiveGetSeries(item);
      const seriesName: string = series.title;

      const existingSeries: SeriesPoint | undefined = chartSeries.find(
        (s: SeriesPoint) => {
          return s.seriesName === seriesName;
        },
      );

      if (existingSeries) {
        existingSeries.data.push({
          x: OneUptimeDate.fromString(item.timestamp),
          y: transformPointValue(item),
        });
      } else {
        const newSeries: SeriesPoint = {
          seriesName: seriesName,
          data: [
            {
              x: OneUptimeDate.fromString(item.timestamp),
              y: transformPointValue(item),
            },
          ],
        };

        chartSeries.push(newSeries);
      }
    }
  } else {
    chartSeries.push({
      seriesName:
        queryConfig.metricAliasData?.legend ||
        queryConfig.metricQueryData.filterData.metricName?.toString() ||
        "",
      data: result.data.map((item: AggregatedModel) => {
        return {
          x: OneUptimeDate.fromString(item.timestamp),
          y: transformPointValue(item),
        };
      }),
    });
  }

  // Each line per second, when the query is converted to a rate.
  if (queryConfig.transformAsRate) {
    for (const series of chartSeries) {
      series.data = getPerSecondPoints({
        points: series.data,
        measuredPer: result.measuredPer,
      });
    }
  }

  /*
   * A total taken from its parts (`sumSeries`, #12713): each group's
   * series, transformed on its own above, added up per point in time into
   * one line named for the query.
   */
  if (queryConfig.sumSeries && chartSeries.length > 0) {
    return [sumSeriesIntoOne(queryConfig, chartSeries)];
  }

  return chartSeries;
}

// Every series' value at each point in time, added up: one line, in time order.
function sumSeriesIntoOne(
  queryConfig: MetricQueryConfigData,
  chartSeries: Array<SeriesPoint>,
): SeriesPoint {
  const totalByTime: Map<number, { x: Date; y: number }> = new Map<
    number,
    { x: Date; y: number }
  >();

  for (const series of chartSeries) {
    for (const point of series.data) {
      const time: number = point.x.getTime();
      const total: { x: Date; y: number } | undefined = totalByTime.get(time);

      if (total) {
        total.y += point.y;
      } else {
        totalByTime.set(time, { x: point.x, y: point.y });
      }
    }
  }

  return {
    seriesName:
      queryConfig.metricAliasData?.legend ||
      queryConfig.metricQueryData.filterData.metricName?.toString() ||
      "",
    data: Array.from(totalByTime.values()).sort(
      (a: { x: Date; y: number }, b: { x: Date; y: number }): number => {
        return a.x.getTime() - b.x.getTime();
      },
    ),
  };
}

// One query's contribution to a chart panel.
interface PanelMember {
  queryConfig: MetricQueryConfigData;
  // Position in metricViewData.queryConfigs (== index into metricResults).
  queryConfigIndex: number;
  result: AggregatedResult;
  series: Array<SeriesPoint>;
  // Effective display unit: metricAliasData.legendUnit || MetricType.unit.
  unit: string;
  // A person typed it on a dashboard's widget, over the metric's own.
  isUnitTyped: boolean;
  metricName: string;
}

/*
 * A chart panel: one rendered chart card. Normally one query, but
 * consecutive queries with `overlayWithPreviousQuery` chain onto the
 * previous query's panel and share its axes.
 */
interface ChartPanel {
  id: string;
  members: Array<PanelMember>;
}

/*
 * Disambiguate series names that collide across a panel's member queries.
 * Within one query, rows of the same name merge into one series (that's
 * the grouped-series contract) — but across overlaid queries a name
 * collision means two DIFFERENT series (e.g. both queries left their
 * default legend, or both group by the same key values), so colliding
 * names are prefixed with the owning query's alias/legend. Non-colliding
 * names are left untouched.
 */
function applyPanelSeriesNaming(members: Array<PanelMember>): void {
  if (members.length <= 1) {
    return;
  }

  const memberCountByName: Map<string, number> = new Map<string, number>();
  for (const member of members) {
    const namesInMember: Set<string> = new Set<string>(
      member.series.map((series: SeriesPoint) => {
        return series.seriesName;
      }),
    );
    for (const name of namesInMember) {
      memberCountByName.set(name, (memberCountByName.get(name) || 0) + 1);
    }
  }

  /*
   * Two overlaid queries can share the same label (e.g. both legends left
   * at the metric-name default). Prefixing colliding grouped series with
   * that shared label would rename both to the IDENTICAL string — and the
   * chart layer merges same-named series into one line, plotting data
   * that belongs to neither query — so shared labels are further
   * disambiguated with the owning query's variable (or position).
   */
  const memberLabels: Array<string> = members.map(
    (member: PanelMember, memberIndex: number) => {
      return (
        member.queryConfig.metricAliasData?.legend ||
        member.metricName ||
        `Query ${memberIndex + 1}`
      );
    },
  );
  const labelCount: Map<string, number> = new Map<string, number>();
  for (const label of memberLabels) {
    labelCount.set(label, (labelCount.get(label) || 0) + 1);
  }

  members.forEach((member: PanelMember, memberIndex: number) => {
    const label: string = memberLabels[memberIndex]!;
    const memberDiscriminator: string =
      member.queryConfig.metricAliasData?.metricVariable ||
      String(memberIndex + 1);
    const uniqueLabel: string =
      (labelCount.get(label) || 0) > 1
        ? `${label} (${memberDiscriminator})`
        : label;
    for (const series of member.series) {
      if ((memberCountByName.get(series.seriesName) || 0) <= 1) {
        continue;
      }
      /*
       * When the series name IS the query label (the ungrouped default is
       * legend||metricName), prefixing would just double it — disambiguate
       * with the query variable (or position) instead.
       */
      series.seriesName =
        label === series.seriesName
          ? `${series.seriesName} (${memberDiscriminator})`
          : `${uniqueLabel}: ${series.seriesName}`;
    }
  });
}

/*
 * The value axes of a panel, and how each member reads on the one it is
 * drawn against (MetricQueryOverlay.readChartAxes, issue #10042): the first
 * axis, in the first member's unit, and, when a member is in a unit of
 * another kind, a second axis on the right, in that member's unit.
 */
interface PanelAxes {
  readingByMember: Map<PanelMember, OverlayAxisReading>;
  // The member whose unit the second axis is in; undefined for none.
  secondAxisLead: PanelMember | undefined;
  /*
   * The members whose unit each of the panel's own scales is in, in order
   * (issue #10080): empty while every member fits one of its axes.
   */
  ownScaleLeads: Array<PanelMember>;
}

function getPanelAxes(members: Array<PanelMember>): PanelAxes {
  const axes: OverlayChartAxes = MetricQueryOverlay.readChartAxes(
    members.map((member: PanelMember): { unit: string; metricName: string } => {
      return { unit: member.unit, metricName: member.metricName };
    }),
  );
  const readingByMember: Map<PanelMember, OverlayAxisReading> = new Map<
    PanelMember,
    OverlayAxisReading
  >();

  members.forEach((member: PanelMember, memberIndex: number): void => {
    readingByMember.set(member, axes.readings[memberIndex]!);
  });

  return {
    readingByMember: readingByMember,
    secondAxisLead:
      axes.secondAxisLeadIndex === null
        ? undefined
        : members[axes.secondAxisLeadIndex],
    ownScaleLeads: axes.ownScaleLeadIndexes.map(
      (leadIndex: number): PanelMember => {
        return members[leadIndex] as PanelMember;
      },
    ),
  };
}

/*
 * The id of a panel's own scale (issue #10080): its lines and exemplars name
 * it, and the chart library draws each to it.
 */
function getOwnScaleId(ownScale: number): string {
  return String(ownScale);
}

/*
 * How a member writes a value in its own unit: the page's formatter for its
 * query when it has one, else its unit's, in the reader's language. On an
 * axis the chart steps itself, its unit's formatter writes the figures the
 * axis's step needs (issue #10079); a page's own formatter writes its own.
 */
function getMemberValueFormatter(
  member: PanelMember,
  language: string,
): ValueAxisFormatter {
  const formatterOptions: ValueFormatterOptions = {
    metricName: member.metricName,
    language: language,
  };
  const pageFormatter: ((value: number) => string) | undefined =
    member.queryConfig.yAxisValueFormatter;

  return (value: number, precision?: ValueAxisPrecision): string => {
    if (pageFormatter) {
      /*
       * The page writes its figure in English; the chart, in the reader's
       * digits. It is asked in English, whatever it writes with
       * (ValueFormatter and formatReaderFigure follow the page, #22160):
       * a figure already in German, "12.350", would be read as twelve and
       * a third and written "12,350".
       */
      return writeFigureInLanguage(
        inEnglishDates((): string => {
          return pageFormatter(value);
        }),
        language,
      );
    }

    return ValueFormatter.formatValue(value, member.unit, {
      ...formatterOptions,
      step: precision?.step,
      largestTick: precision?.largestTick,
    });
  };
}

/*
 * For a member whose values are spans of time, the seconds one value stands
 * for: its axis steps in natural units of time, a quarter of an hour, not a
 * decimal fraction of one (issue #10118). None for a member a page writes
 * with its own formatter, which writes its figures its own way.
 */
function getMemberDurationUnitInSeconds(
  member: PanelMember,
): number | undefined {
  return member.queryConfig.yAxisValueFormatter
    ? undefined
    : ValueFormatter.getDurationUnitInSeconds(member.unit);
}

/*
 * The soft range of a percent axis, over the series drawn against it: the
 * full percent scale, so 25% reads as a quarter of the axis, stretched to
 * any value past it, and fitted to the data when it all sits well under it.
 * A 0-1 fraction's scale ends at 1, a percent's at 100.
 */
function getPercentAxisRange(
  series: Array<SeriesPoint>,
  isFractionScale: boolean,
): { min: number; max: number } {
  const baseline: number = isFractionScale ? 1 : 100;
  let observedMax: number = Number.NEGATIVE_INFINITY;
  let observedMin: number = 0;
  let hasFinitePoint: boolean = false;

  for (const oneSeries of series) {
    for (const point of oneSeries.data) {
      if (typeof point.y === "number" && Number.isFinite(point.y)) {
        hasFinitePoint = true;
        if (point.y > observedMax) {
          observedMax = point.y;
        }
        if (point.y < observedMin) {
          observedMin = point.y;
        }
      }
    }
  }

  if (!hasFinitePoint) {
    return { min: 0, max: baseline };
  }

  if (observedMax < baseline * 0.25) {
    const headroom: number = observedMax > 0 ? observedMax * 0.25 : 0;
    return { min: observedMin, max: observedMax + headroom };
  }

  return { min: observedMin, max: Math.max(observedMax, baseline) };
}

// A member's series with every value read in the unit of the axis it is on.
function toChartUnitSeries(
  series: Array<SeriesPoint>,
  reading: OverlayUnitReading,
): Array<SeriesPoint> {
  return series.map((oneSeries: SeriesPoint): SeriesPoint => {
    return {
      ...oneSeries,
      data: oneSeries.data.map(
        (point: SeriesPoint["data"][number]): SeriesPoint["data"][number] => {
          return {
            ...point,
            y: MetricQueryOverlay.toChartUnit(point.y, reading),
          };
        },
      ),
    };
  });
}

/**
 * Render the per-chart control panel for a high-cardinality metric
 * chart. Combines a compact toolbar (search, Top-N selector, show-all
 * toggle, reset hidden) with an interactive colored legend that doubles
 * as the chart's legend — the Recharts built-in legend is suppressed when
 * this panel is present (see ChartGroup). Each chip shows the same
 * color as its line on the chart, and clicking a chip toggles
 * visibility so users can isolate one series out of hundreds.
 */
function renderSeriesControls(input: {
  chartId: string;
  controls: SeriesControlsState;
  updateControls: (
    chartId: string,
    updates: Partial<SeriesControlsState>,
  ) => void;
  fullSeries: Array<SeriesPoint>;
  displayableSeries: Array<SeriesPoint>;
  totalSeries: number;
  hiddenFromTopN: number;
  needsTopN: boolean;
  // Effective Top-N cap for this chart (query topN or the default).
  effectiveTopN: number;
  // Whether the Top-N cap is currently lifted (client toggle or topN write).
  isShowAllActive: boolean;
  onToggleShowAll: () => void;
  /*
   * When set, renders the Top-N count selector (5/10/25/50) — provided by
   * query panels, which persist the choice as `metricQueryData.topN`.
   * Formula charts (client-side evaluation, nothing to refetch) omit it.
   */
  onTopNChange?: ((topN: number) => void) | undefined;
  /*
   * Total number of matching groups reported by the server's Top-K
   * ranking phase — drives the "Showing top k of N series" banner when
   * it exceeds what was fetched.
   */
  serverTotalGroups?: number | undefined;
  // Result hit a server LIMIT without Top-K metadata — completeness unknown.
  serverTruncatedWithoutTopK?: boolean | undefined;
  /*
   * Maps a displayed series (by name + display position) to the exact
   * color the chart renders it in, so chips and lines always agree.
   */
  resolveColor: SeriesColorResolver;
  /*
   * Rendered in the panel's reserved meta slot — used for the
   * mixed-display-unit warning on overlay panels.
   */
  warningElement?: ReactElement | undefined;
  /*
   * Human-readable display unit shown as the panel's unit badge. Empty
   * string hides the badge (dimensionless metrics).
   */
  unitLabel: string;
  /*
   * The unit of the chart's second value axis, on its right (issue #10042):
   * set, the two badges name the axis each unit is on, and each chip the
   * axis its series is drawn against (axisOfSeries).
   */
  secondAxisUnitLabel?: string | undefined;
  /*
   * The unit of each of the chart's scales of their own (issue #10080), for
   * series in a third kind of unit: each gets a badge, "Own scale:
   * Milliseconds", and each of their chips says "Own scale".
   */
  ownScaleUnitLabels?: Array<string> | undefined;
  axisOfSeries?: ((seriesName: string) => OverlayAxis) | undefined;
  /*
   * Formats a series value (peak/avg/latest) for display next to its name,
   * using the same unit/precision as the axis the series is drawn against.
   */
  valueFormatter: (value: number, seriesName: string) => string;
  /*
   * When set, every chip grows a magnifier button that opens the
   * per-series investigate menu, anchored under the button.
   */
  onInvestigateSeries?:
    | ((
        seriesName: string,
        anchor: { x: number; y: number },
        trigger: HTMLElement | null,
      ) => void)
    | undefined;
  /*
   * The series whose investigate menu is currently open — drives
   * aria-expanded on that chip's magnifier button.
   */
  investigatedSeriesName?: string | null | undefined;
  // The reader's language, for every word the panel draws.
  translator: Translator;
  // Compact single-row legend bar for fixed-height dashboard widgets.
  isCompact?: boolean | undefined;
  /*
   * A chart with little height: the series on one line and nothing else
   * (SeriesLegendLine), named by their groups' values.
   */
  isShort?: boolean | undefined;
  groupByKeys: Array<string>;
}): ReactElement {
  const {
    translator,
    isCompact,
    isShort,
    groupByKeys,
    chartId,
    controls,
    updateControls,
    fullSeries,
    displayableSeries,
    totalSeries,
    hiddenFromTopN,
    needsTopN,
    effectiveTopN,
    isShowAllActive,
    onToggleShowAll,
    onTopNChange,
    serverTotalGroups,
    serverTruncatedWithoutTopK,
    resolveColor,
    warningElement,
    unitLabel,
    secondAxisUnitLabel,
    ownScaleUnitLabels,
    axisOfSeries,
    valueFormatter,
    onInvestigateSeries,
    investigatedSeriesName,
  } = input;

  /*
   * On a chart with two value axes, each badge says which axis its unit is
   * on: "Left axis: Percent", "Right axis: Bytes", and a unit neither axis
   * can say, which has a scale of its own, says so: "Own scale:
   * Milliseconds" (issue #10080).
   */
  const axisUnitBadges: Array<string> = secondAxisUnitLabel
    ? [
        ...(unitLabel
          ? [
              translator.translateTemplate("Left axis: {{unit}}", {
                unit: unitLabel,
              }),
            ]
          : []),
        translator.translateTemplate("Right axis: {{unit}}", {
          unit: secondAxisUnitLabel,
        }),
        ...(ownScaleUnitLabels || []).map((ownScaleUnit: string): string => {
          return translator.translateTemplate("Own scale: {{unit}}", {
            unit: ownScaleUnit,
          });
        }),
      ]
    : unitLabel
      ? [unitLabel]
      : [];

  const sortBy: SeriesSortBy = controls.sortBy;
  /*
   * The value shown next to each node reflects the active sort. Name sort
   * has no value of its own, so we still show peak — the most useful "how
   * high did this get" number.
   */
  const displayStat: SeriesValueStat = getRankingStat(sortBy);
  const rankedByLabel: string =
    SERIES_SORT_OPTIONS.find((option: SeriesSortOption) => {
      return option.key === sortBy;
    })?.rankedByLabel || translationKey("ranked by peak value");

  /*
   * Map each currently-rendered series to the same color the chart
   * assigned it (position-based over the displayed series). Series that
   * aren't on the chart right now (hidden by user or filtered out) get
   * no color and render as a muted dot below.
   */
  const colorByName: Map<string, ChartColorValue> = new Map<
    string,
    ChartColorValue
  >();
  displayableSeries.forEach((series: SeriesPoint, i: number) => {
    colorByName.set(series.seriesName, resolveColor(series.seriesName, i));
  });

  /*
   * Chips mirror the search filter too — otherwise typing "foo" would
   * narrow the chart but leave a noisy, unrelated chip row above.
   */
  const searchQuery: string = controls.searchQuery.trim().toLowerCase();
  const seriesForChips: Array<SeriesPoint> =
    searchQuery === ""
      ? fullSeries
      : fullSeries.filter((s: SeriesPoint) => {
          return isSeriesFoundBySearch(s.seriesName, searchQuery, translator);
        });

  /*
   * Top-N is picked from the value-ranked list, then the chips are ordered
   * by the user's chosen sort (default: peak value, highest first) so the
   * node with the highest value sits at the top of the list. Ordering the
   * node list — not the chart series — is what keeps line colors stable
   * across refreshes (colors are assigned by chart-series position).
   */
  const visibleForChips: Array<SeriesPoint> = sortSeriesForDisplay(
    isShowAllActive ? seriesForChips : seriesForChips.slice(0, effectiveTopN),
    sortBy,
  );

  const toggleSeries: (seriesName: string) => void = (
    seriesName: string,
  ): void => {
    const next: Set<string> = new Set<string>(controls.hiddenSeries);
    if (next.has(seriesName)) {
      next.delete(seriesName);
    } else {
      next.add(seriesName);
    }
    updateControls(chartId, { hiddenSeries: next });
  };

  const serverHasMoreSeries: boolean =
    serverTotalGroups !== undefined && serverTotalGroups > totalSeries;

  /*
   * The axis a series is drawn against, on a chart with two, or that it has
   * a scale of its own, with no axis (issue #10080).
   */
  const getAxisLabel: (seriesName: string) => string | null = (
    seriesName: string,
  ): string | null => {
    const seriesAxis: OverlayAxis | undefined = axisOfSeries
      ? axisOfSeries(seriesName)
      : undefined;

    return seriesAxis === undefined
      ? null
      : (seriesAxis === OverlayAxis.OwnScale
          ? translator.translateText("Own scale")
          : seriesAxis === OverlayAxis.Second
            ? translator.translateText("Right axis")
            : translator.translateText("Left axis")) || null;
  };

  if (isShort) {
    return (
      <SeriesLegendLine
        entries={visibleForChips.map(
          (series: SeriesPoint): SeriesLegendEntry => {
            const isHidden: boolean = controls.hiddenSeries.has(
              series.seriesName,
            );

            return {
              seriesName: series.seriesName,
              name: getSeriesLegendName({
                seriesName: series.seriesName,
                groupByKeys,
                translator,
              }),
              fullName: getSeriesNameForReader(series.seriesName, translator),
              color: isHidden ? undefined : colorByName.get(series.seriesName),
              isHidden,
              axisLabel: getAxisLabel(series.seriesName),
            };
          },
        )}
        onToggleSeries={toggleSeries}
        totalSeries={serverHasMoreSeries ? serverTotalGroups! : totalSeries}
        isDataCut={Boolean(serverTruncatedWithoutTopK)}
      />
    );
  }

  const hasStatus: boolean =
    hiddenFromTopN > 0 || controls.hiddenSeries.size > 0;

  const visibleCount: number = displayableSeries.length;

  /*
   * Every visible series was hidden via the legend (not by a search
   * filter, which has its own "no match" message) — the chart body above
   * is empty, so say why.
   */
  const allSeriesHidden: boolean =
    visibleCount === 0 &&
    totalSeries > 0 &&
    controls.hiddenSeries.size > 0 &&
    searchQuery === "";

  /*
   * Single-series charts keep the meta strip + legend chip but skip the
   * search/sort toolbar — there is nothing to filter or rank.
   */
  const showToolbar: boolean =
    totalSeries > 1 ||
    needsTopN ||
    isShowAllActive ||
    controls.hiddenSeries.size > 0;

  /*
   * Label the show-all toggle with the true group count when the server
   * told us it kept only the top K of a larger set.
   */
  const showAllCount: number = serverHasMoreSeries
    ? serverTotalGroups!
    : totalSeries;
  const revertTopNLabel: number =
    effectiveTopN >= SHOW_ALL_SERIES_TOP_N
      ? DEFAULT_TOP_N_SERIES
      : effectiveTopN;

  const topNSelectValue: string =
    effectiveTopN >= SHOW_ALL_SERIES_TOP_N ? "all" : String(effectiveTopN);
  const topNChoices: Array<number> = TOP_N_CHOICES.includes(effectiveTopN)
    ? TOP_N_CHOICES
    : effectiveTopN >= SHOW_ALL_SERIES_TOP_N
      ? TOP_N_CHOICES
      : [...TOP_N_CHOICES, effectiveTopN].sort((a: number, b: number) => {
          return a - b;
        });

  // The pickers' choices, in the reader's language.
  const sortOptions: Array<DropdownOption> = SERIES_SORT_OPTIONS.map(
    (option: SeriesSortOption): DropdownOption => {
      return getTranslatedDropdownOption(
        option.key,
        translator.translateTemplate("Sort: {{label}}", {
          label: translatableTerm(option.label),
        }),
      );
    },
  );
  const topNOptions: Array<DropdownOption> = [
    ...topNChoices.map((choice: number): DropdownOption => {
      return getTranslatedDropdownOption(
        String(choice),
        translator.translateTemplate("Top {{count}}", {
          count: choice,
        }),
      );
    }),
    ...(topNSelectValue === "all"
      ? [
          getTranslatedDropdownOption(
            "all",
            translator.translateText("All series") || "All series",
          ),
        ]
      : []),
  ];

  const useSingleRowCompact: boolean = Boolean(
    isCompact &&
      !showToolbar &&
      !allSeriesHidden &&
      !hasStatus &&
      !serverHasMoreSeries &&
      !serverTruncatedWithoutTopK &&
      !warningElement,
  );

  const unitBadgeElements: Array<ReactElement> = axisUnitBadges.map(
    (badge: string, badgeIndex: number): ReactElement => {
      return (
        <span
          key={`${badgeIndex}-${badge}`}
          data-testid={
            secondAxisUnitLabel ? CHART_AXIS_UNIT_TEST_ID : undefined
          }
          className="inline-flex"
        >
          <Pill
            text={badge}
            isUserContent={true}
            tone={PillTone.Neutral}
            isDotHidden={true}
          />
        </span>
      );
    },
  );

  const chipElements: Array<ReactElement> = visibleForChips.map(
    (series: SeriesPoint) => {
      const isHidden: boolean = controls.hiddenSeries.has(series.seriesName);
      const color: ChartColorValue | undefined = colorByName.get(
        series.seriesName,
      );
      const statValue: number | null = computeSeriesStat(series, displayStat);
      const valueLabel: string | null =
        statValue === null
          ? null
          : valueFormatter(statValue, series.seriesName);
      const axisLabel: string | null = getAxisLabel(series.seriesName);
      // Its name as the reader reads it: "(unset)" in their words.
      const readerName: string = getSeriesNameForReader(
        series.seriesName,
        translator,
      );
      /*
       * A chip never runs past its row. On a narrow widget - a chart
       * half of a tablet's board wide - the series' name gives way
       * first, but keeps its first letters (SERIES_CHIP_NAME_CLASS_NAME);
       * only then does the value, cut at its end. The value used to
       * keep its whole width and the name shrank to nothing: "93.9
       * req per Second" with no name before it.
       */
      return (
        <div
          key={series.seriesName}
          className={`group inline-flex min-w-0 max-w-full items-stretch rounded-md border transition ${
            isHidden
              ? "border-gray-100 bg-white hover:border-gray-200"
              : "border-gray-200 bg-white hover:border-gray-300"
          }`}
        >
          <button
            type="button"
            aria-pressed={!isHidden}
            onClick={(): void => {
              toggleSeries(series.seriesName);
            }}
            className={`inline-flex min-w-0 items-center gap-1.5 px-2 py-0.5 text-xs transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400 ${
              onInvestigateSeries ? "rounded-l-md" : "rounded-md"
            } ${
              isHidden
                ? "text-gray-400 hover:text-gray-500"
                : "text-gray-700 hover:bg-gray-50 hover:text-gray-900"
            }`}
            title={translator.translateTemplate(
              isHidden
                ? "{{name}} — click to show"
                : "{{name}} — click to hide",
              { name: readerName },
            )}
          >
            <SeriesDot color={isHidden ? undefined : color} />
            {/*
             * The series' name and its value are data, in whatever
             * language they were written: each reads its own way
             * (IsolatedText), so on a Persian page an English name
             * cut short keeps its start ("Req...", not "...sts").
             */}
            <IsolatedText
              text={readerName}
              className={`${SERIES_CHIP_NAME_CLASS_NAME} ${
                isHidden ? "line-through" : ""
              }`}
            />
            {valueLabel !== null ? (
              <IsolatedText
                text={valueLabel}
                className={`${SERIES_CHIP_VALUE_CLASS_NAME} tabular-nums font-medium ${
                  isHidden ? "text-gray-300" : "text-gray-500"
                }`}
              />
            ) : null}
            {axisLabel !== null ? (
              <span
                data-testid={SERIES_CHIP_AXIS_TEST_ID}
                className={`shrink-0 whitespace-nowrap rounded bg-gray-100 px-1 text-[11px] font-medium leading-4 ${
                  isHidden ? "text-gray-500" : "text-gray-600"
                }`}
              >
                {axisLabel}
              </span>
            ) : null}
          </button>
          {onInvestigateSeries ? (
            <button
              type="button"
              aria-label={translator.translateTemplate("Investigate {{name}}", {
                name: readerName,
              })}
              aria-haspopup="menu"
              aria-expanded={investigatedSeriesName === series.seriesName}
              title={translator.translateText(
                "Investigate this series — logs, traces, and more",
              )}
              onClick={(event: React.MouseEvent<HTMLButtonElement>): void => {
                event.stopPropagation();
                const rect: DOMRect =
                  event.currentTarget.getBoundingClientRect();
                onInvestigateSeries(
                  series.seriesName,
                  {
                    x: rect.left,
                    y: rect.bottom + 4,
                  },
                  event.currentTarget,
                );
              }}
              /*
               * Idle gray-500, not gray-300/400: the icon-only
               * control needs >= 3:1 contrast on the white chip
               * (WCAG 1.4.11) in its resting state too.
               */
              className="inline-flex items-center rounded-r-md border-l border-gray-100 px-1.5 text-gray-500 transition hover:bg-indigo-50 hover:text-indigo-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
            >
              <Icon icon={IconProp.MagnifyingGlass} className="h-3 w-3" />
            </button>
          ) : null}
        </div>
      );
    },
  );

  if (useSingleRowCompact) {
    return (
      <div className="flex flex-wrap items-center gap-1.5 max-h-14 overflow-y-auto">
        {chipElements}
        {unitBadgeElements}
        {totalSeries > 1 ? (
          <span className="text-xs text-gray-500">
            {translator.translatePlural(SERIES_COUNT_TEMPLATE, totalSeries)}
          </span>
        ) : null}
      </div>
    );
  }

  return (
    <div className="space-y-2">
      {/*
       * Reserved meta slot — unit badge, series count, and every
       * truncation/mismatch banner live here so they always appear in
       * the same place instead of floating between controls.
       */}
      <div className="flex flex-wrap items-center gap-2">
        {unitBadgeElements}
        <span className="text-xs text-gray-500">
          {translator.translatePlural(SERIES_COUNT_TEMPLATE, totalSeries)}
        </span>
        {serverHasMoreSeries ? (
          <span className="text-xs text-gray-500">
            <TranslatedSentence
              template="Showing top {{shown}} of {{total}} series"
              slots={{
                shown: (
                  <span className="font-medium text-gray-700">
                    {formatReaderNumber(totalSeries)}
                  </span>
                ),
                total: (
                  <span className="font-medium text-gray-700">
                    {formatReaderNumber(serverTotalGroups!)}
                  </span>
                ),
              }}
            />
          </span>
        ) : null}
        {serverTruncatedWithoutTopK ? (
          <HintChip variant="amber">
            {translator.translateText(
              "Results truncated by server row limit — data may be incomplete.",
            )}
          </HintChip>
        ) : null}
        {warningElement || null}
      </div>

      {allSeriesHidden ? (
        <div className="rounded-lg border border-dashed border-gray-300 bg-gray-50 px-4 py-6 text-center">
          <div className="mx-auto flex h-8 w-8 items-center justify-center rounded-full bg-gray-100">
            <Icon icon={IconProp.EyeSlash} className="h-4 w-4 text-gray-400" />
          </div>
          <p className="mt-2 text-sm font-medium text-gray-900">
            {translator.translateText("All series hidden")}
          </p>
          <p className="mt-0.5 text-xs text-gray-500">
            {translator.translateText(
              "Every series on this chart is hidden — click a series below to show it again.",
            )}
          </p>
          <button
            type="button"
            className="mt-3 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
            onClick={(): void => {
              updateControls(chartId, { hiddenSeries: new Set<string>() });
            }}
          >
            {translator.translateText("Show all series")}
          </button>
        </div>
      ) : null}

      {showToolbar ? (
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative flex-1 min-w-[220px]">
            <svg
              aria-hidden="true"
              className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-gray-400"
              viewBox="0 0 20 20"
              fill="currentColor"
            >
              <path
                fillRule="evenodd"
                clipRule="evenodd"
                d="M9 3.5a5.5 5.5 0 1 0 3.352 9.858l3.645 3.645a.75.75 0 1 0 1.06-1.06l-3.644-3.645A5.5 5.5 0 0 0 9 3.5ZM5 9a4 4 0 1 1 8 0 4 4 0 0 1-8 0Z"
              />
            </svg>
            <input
              data-unsaved-changes-ignore
              type="text"
              value={controls.searchQuery}
              aria-label={translator.translateText("Filter series by name")}
              onChange={(e: React.ChangeEvent<HTMLInputElement>): void => {
                updateControls(chartId, { searchQuery: e.target.value });
              }}
              placeholder={translator.translatePlural(
                FILTER_SERIES_TEMPLATE,
                totalSeries,
              )}
              className="w-full rounded-md border border-gray-200 bg-white pl-8 pr-3 py-1.5 text-xs text-gray-700 placeholder-gray-400 focus:border-indigo-400 focus:outline-none focus:ring-1 focus:ring-indigo-400"
            />
          </div>
          <div className="flex items-center gap-1.5">
            <label htmlFor={`series-sort-${chartId}`} className="sr-only">
              {translator.translateText("Sort series by")}
            </label>
            <div title={translator.translateText("Sort series by")}>
              <Dropdown
                inputId={`series-sort-${chartId}`}
                className="relative w-40 max-w-full overflow-visible"
                isCompact={true}
                options={sortOptions}
                value={findDropdownOption(sortOptions, sortBy)}
                // The series are always in some order.
                isClearable={false}
                onChange={(
                  next: DropdownValue | Array<DropdownValue> | null,
                ): void => {
                  const picked: string | null = readPickedDropdownValue(next);

                  if (picked !== null && picked !== sortBy) {
                    updateControls(chartId, {
                      sortBy: picked as SeriesSortBy,
                    });
                  }
                }}
              />
            </div>
            {onTopNChange &&
            (needsTopN ||
              isShowAllActive ||
              effectiveTopN !== DEFAULT_TOP_N_SERIES) ? (
              <>
                <label htmlFor={`series-top-n-${chartId}`} className="sr-only">
                  {translator.translateText("Number of series to show")}
                </label>
                <div
                  title={translator.translateText(
                    "How many series to fetch and plot",
                  )}
                >
                  <Dropdown
                    inputId={`series-top-n-${chartId}`}
                    className="relative w-32 max-w-full overflow-visible"
                    isCompact={true}
                    options={topNOptions}
                    value={findDropdownOption(topNOptions, topNSelectValue)}
                    // A chart always plots some number of series.
                    isClearable={false}
                    onChange={(
                      next: DropdownValue | Array<DropdownValue> | null,
                    ): void => {
                      const picked: string | null =
                        readPickedDropdownValue(next);

                      /*
                       * "All series" is shown only while every series is
                       * plotted, and picking it again changes nothing.
                       */
                      if (
                        picked === null ||
                        picked === "all" ||
                        picked === topNSelectValue
                      ) {
                        return;
                      }

                      onTopNChange(Number(picked));
                    }}
                  />
                </div>
              </>
            ) : null}
            {needsTopN || isShowAllActive ? (
              <button
                type="button"
                className="rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                onClick={(): void => {
                  onToggleShowAll();
                }}
              >
                {isShowAllActive
                  ? translator.translateTemplate("Top {{count}}", {
                      count: revertTopNLabel,
                    })
                  : translator.translateTemplate("Show all {{count}}", {
                      count: translator.formatNumber(showAllCount),
                    })}
              </button>
            ) : null}
            {controls.hiddenSeries.size > 0 ? (
              <button
                type="button"
                className="rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                onClick={(): void => {
                  updateControls(chartId, {
                    hiddenSeries: new Set<string>(),
                  });
                }}
              >
                {translator.translateTemplate("Show {{count}} hidden", {
                  count: translator.formatNumber(controls.hiddenSeries.size),
                })}
              </button>
            ) : null}
          </div>
        </div>
      ) : null}

      {hasStatus ? (
        <div className="text-xs text-gray-500">
          <TranslatedSentence
            template="{{visible}} of {{total}} series shown"
            slots={{
              visible: (
                <span className="font-medium text-gray-700">
                  {formatReaderNumber(visibleCount)}
                </span>
              ),
              total: (
                <span className="font-medium text-gray-700">
                  {formatReaderNumber(totalSeries)}
                </span>
              ),
            }}
          />
          {hiddenFromTopN > 0 ? (
            <span className="text-gray-500">
              <InlineSeparator />
              {translator.translateText(rankedByLabel)}
            </span>
          ) : null}
          {controls.hiddenSeries.size > 0 ? (
            <span className="text-gray-500">
              <InlineSeparator />
              {translator.translateTemplate("{{count}} hidden", {
                count: translator.formatNumber(controls.hiddenSeries.size),
              })}
            </span>
          ) : null}
        </div>
      ) : null}

      <div className="flex flex-wrap gap-1 max-h-16 overflow-y-auto">
        {visibleForChips.length === 0 ? (
          <div className="py-1 text-xs italic text-gray-500">
            {translator.translateTemplate("No series match “{{search}}”", {
              search: controls.searchQuery,
            })}
          </div>
        ) : (
          chipElements
        )}
      </div>
    </div>
  );
}

const MetricCharts: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * Exemplar data keyed by (metric name + sanitized attribute filters) —
   * see getExemplarStateKey. Two differently-filtered charts of the same
   * metric get their own (matching) dot sets; identically-filtered charts
   * share one fetch.
   */
  const [exemplarsByQueryKey, setExemplarsByQueryKey] = useState<
    Record<string, Array<ExemplarPoint>>
  >({});

  // Per-chart controls (search, hidden set, show-all) keyed by chart id.
  const [seriesControlsByChart, setSeriesControlsByChart] = useState<
    Record<string, SeriesControlsState>
  >({});

  const getControls: (chartId: string) => SeriesControlsState = (
    chartId: string,
  ): SeriesControlsState => {
    return seriesControlsByChart[chartId] || defaultSeriesControlsState;
  };

  const updateControls: (
    chartId: string,
    updates: Partial<SeriesControlsState>,
  ) => void = (
    chartId: string,
    updates: Partial<SeriesControlsState>,
  ): void => {
    setSeriesControlsByChart((prev: Record<string, SeriesControlsState>) => {
      const current: SeriesControlsState =
        prev[chartId] || defaultSeriesControlsState;
      return {
        ...prev,
        [chartId]: { ...current, ...updates },
      };
    });
  };

  /*
   * Build a stable dependency for the exemplar effect. Previously this
   * depended on `props.metricViewData.queryConfigs` (a fresh array on
   * every parent render) which kicked off N exemplar requests per
   * widget per re-render. We now key off the start/end timestamps and
   * the deduplicated set of (metric name + sanitized filters) targets —
   * re-runs only when the time window, metric set, or filters actually
   * change.
   */
  /*
   * Resolved through the shared coercion rather than `instanceof Date`: a
   * window restored from a stored incident/alert snapshot holds ISO strings,
   * and testing the class left startMs/endMs undefined there — which made the
   * effect below bail, so exemplar drill-down dots never appeared on the one
   * surface where jumping from a spike to the causing trace matters most.
   */
  const exemplarWindow: InBetween<Date> | null =
    TelemetryQueryTimeRange.toDateWindow(props.metricViewData.startAndEndDate);
  const startMs: number | undefined = exemplarWindow?.startValue.getTime();
  const endMs: number | undefined = exemplarWindow?.endValue.getTime();

  interface ExemplarTarget {
    key: string;
    metricName: string;
    attributes: Dictionary<DictionaryEntryValue> | undefined;
    serviceIds: Array<string>;
  }

  const exemplarTargets: Array<ExemplarTarget> = (() => {
    const targetsByKey: Map<string, ExemplarTarget> = new Map<
      string,
      ExemplarTarget
    >();
    props.metricViewData.queryConfigs.forEach(
      (queryConfig: MetricQueryConfigData, index: number) => {
        const metricName: string =
          queryConfig.metricQueryData.filterData.metricName?.toString() || "";
        if (!metricName) {
          return;
        }
        /*
         * Skip exemplar scans for queries that plotted zero data points —
         * an empty chart has no series to attach exemplar dots to.
         */
        const queryResult: AggregatedResult | undefined =
          props.metricResults[index];
        if (
          !queryResult ||
          !queryResult.data ||
          queryResult.data.length === 0
        ) {
          return;
        }
        const key: string = getExemplarStateKey(queryConfig);
        if (targetsByKey.has(key)) {
          return;
        }
        targetsByKey.set(key, {
          key,
          metricName,
          attributes: sanitizeAttributeFilters(
            queryConfig.metricQueryData.filterData.attributes as
              | Dictionary<DictionaryEntryValue>
              | undefined,
          ),
          serviceIds: MetricQueryServices.getServiceIds(queryConfig),
        });
      },
    );
    return Array.from(targetsByKey.values());
  })();

  const exemplarTargetsKey: string = exemplarTargets
    .map((target: ExemplarTarget) => {
      return target.key;
    })
    .sort()
    .join("\n");

  /*
   * Snap exemplar window dependencies to 60s buckets so 10-30s dashboard
   * auto-refresh ticks do not re-trigger exemplar scans on every beat, and
   * keep a 5-minute negative cooldown for targets that returned zero exemplars.
   */
  const exemplarStartBucket: number | undefined =
    startMs !== undefined ? Math.floor(startMs / 60_000) * 60_000 : undefined;
  const exemplarEndBucket: number | undefined =
    endMs !== undefined ? Math.floor(endMs / 60_000) * 60_000 : undefined;
  const emptyExemplarCooldownRef: React.MutableRefObject<Map<string, number>> =
    useRef<Map<string, number>>(new Map());

  useEffect(() => {
    if (
      startMs === undefined ||
      endMs === undefined ||
      exemplarStartBucket === undefined ||
      exemplarEndBucket === undefined
    ) {
      return;
    }

    if (exemplarTargets.length === 0) {
      return;
    }

    let cancelled: boolean = false;
    const startAndEndDate: InBetween<Date> = new InBetween<Date>(
      new Date(startMs),
      new Date(endMs),
    );
    const now: number = Date.now();

    const activeTargets: Array<ExemplarTarget> = exemplarTargets.filter(
      (target: ExemplarTarget): boolean => {
        const cooldownKey: string = `${target.key}|${exemplarStartBucket}|${exemplarEndBucket}`;
        const cooldownUntil: number | undefined =
          emptyExemplarCooldownRef.current.get(cooldownKey);
        return !cooldownUntil || cooldownUntil <= now;
      },
    );

    if (activeTargets.length === 0) {
      return;
    }

    const fetchSingleTarget: (target: ExemplarTarget) => void = (
      target: ExemplarTarget,
    ): void => {
      const cooldownKey: string = `${target.key}|${exemplarStartBucket}|${exemplarEndBucket}`;
      MetricUtil.fetchExemplars({
        metricName: target.metricName,
        startAndEndDate,
        attributes: target.attributes,
        serviceIds: target.serviceIds,
      })
        .then((exemplars: Array<ExemplarPoint>) => {
          if (cancelled) {
            return;
          }
          if (exemplars.length === 0) {
            emptyExemplarCooldownRef.current.set(
              cooldownKey,
              Date.now() + 5 * 60_000,
            );
          }
          setExemplarsByQueryKey(
            (prev: Record<string, Array<ExemplarPoint>>) => {
              return {
                ...prev,
                [target.key]: exemplars,
              };
            },
          );
        })
        .catch(() => {
          // Best-effort: don't break charts if exemplar fetch fails
        });
    };

    const fetchForTargets: (targets: Array<ExemplarTarget>) => void = (
      targets: Array<ExemplarTarget>,
    ): void => {
      for (const target of targets) {
        fetchSingleTarget(target);
      }
    };

    /*
     * Gate per-chart raw exemplar scans behind a single batched, cached
     * availability check so metrics with zero exemplars (95%+ of metrics)
     * never scan raw MetricItemV3. Guarded with `typeof` for unit tests
     * that mock MetricUtil with only its legacy methods.
     */
    if (typeof MetricUtil.checkMetricsHaveExemplars === "function") {
      const uniqueMetricNames: Array<string> = Array.from(
        new Set(
          activeTargets.map((target: ExemplarTarget): string => {
            return target.metricName;
          }),
        ),
      );

      MetricUtil.checkMetricsHaveExemplars({
        metricNames: uniqueMetricNames,
        startAndEndDate,
      })
        .then((availability: Record<string, boolean> | null) => {
          if (cancelled) {
            return;
          }
          if (!availability) {
            fetchForTargets(activeTargets);
            return;
          }
          const targetsWithExemplars: Array<ExemplarTarget> = [];
          for (const target of activeTargets) {
            if (availability[target.metricName] === false) {
              const cooldownKey: string = `${target.key}|${exemplarStartBucket}|${exemplarEndBucket}`;
              emptyExemplarCooldownRef.current.set(
                cooldownKey,
                Date.now() + 5 * 60_000,
              );
            } else {
              targetsWithExemplars.push(target);
            }
          }
          fetchForTargets(targetsWithExemplars);
        })
        .catch(() => {
          if (!cancelled) {
            fetchForTargets(activeTargets);
          }
        });
    } else {
      fetchForTargets(activeTargets);
    }

    return () => {
      cancelled = true;
    };
  }, [exemplarStartBucket, exemplarEndBucket, exemplarTargetsKey]);

  /*
   * Exemplar pivot menu. Clicking an exemplar dot no longer jumps straight
   * to the trace view — it opens a small menu offering the trace view (the
   * previous behavior, same route) or the logs explorer scoped to the
   * exemplar's trace + the chart window. The chart layer's exemplar
   * callback carries no mouse event, so the anchor position comes from a
   * capture-phase document listener that runs before the dot's own click
   * handler. Surfaces without exemplar dots (public dashboards suppress
   * the fetch entirely) never render it.
   */
  const lastPointerPositionRef: React.MutableRefObject<{
    x: number;
    y: number;
  }> = useRef<{ x: number; y: number }>({ x: 0, y: 0 });

  useEffect(() => {
    const capturePointerPosition: (event: MouseEvent) => void = (
      event: MouseEvent,
    ): void => {
      lastPointerPositionRef.current = { x: event.clientX, y: event.clientY };
    };
    document.addEventListener("mousedown", capturePointerPosition, true);
    return () => {
      document.removeEventListener("mousedown", capturePointerPosition, true);
    };
  }, []);

  const [exemplarMenu, setExemplarMenu] = useState<ExemplarMenuState | null>(
    null,
  );

  const {
    ref: exemplarMenuRef,
    isComponentVisible: isExemplarMenuVisible,
    setIsComponentVisible: setIsExemplarMenuVisible,
  } = useComponentOutsideClick(false);

  const closeExemplarMenu: VoidFunction = useCallback((): void => {
    setIsExemplarMenuVisible(false);
    setExemplarMenu(null);
  }, [setIsExemplarMenuVisible]);

  const handleExemplarClick: (exemplar: ExemplarPoint) => void = useCallback(
    (exemplar: ExemplarPoint): void => {
      const pointer: { x: number; y: number } = lastPointerPositionRef.current;
      const maxX: number =
        window.innerWidth -
        EXEMPLAR_MENU_WIDTH_PX -
        EXEMPLAR_MENU_VIEWPORT_MARGIN_PX;
      const maxY: number =
        window.innerHeight -
        EXEMPLAR_MENU_HEIGHT_PX -
        EXEMPLAR_MENU_VIEWPORT_MARGIN_PX;

      setExemplarMenu({
        exemplar,
        position: {
          x: Math.max(
            EXEMPLAR_MENU_VIEWPORT_MARGIN_PX,
            Math.min(pointer.x, maxX),
          ),
          y: Math.max(
            EXEMPLAR_MENU_VIEWPORT_MARGIN_PX,
            Math.min(pointer.y, maxY),
          ),
        },
      });
      setIsExemplarMenuVisible(true);
    },
    [setIsExemplarMenuVisible],
  );

  // Focus the first action when the menu opens (menu keyboard pattern).
  useEffect(() => {
    if (!exemplarMenu || !isExemplarMenuVisible) {
      return;
    }
    requestAnimationFrame(() => {
      const menuElement: HTMLElement | null =
        exemplarMenuRef.current as HTMLElement | null;
      menuElement?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    });
  }, [exemplarMenu, isExemplarMenuVisible, exemplarMenuRef]);

  const handleExemplarMenuKeyDown: (
    event: React.KeyboardEvent<HTMLDivElement>,
  ) => void = (event: React.KeyboardEvent<HTMLDivElement>): void => {
    navigateMenuWithKeyboard({
      event,
      menuElement: exemplarMenuRef.current as HTMLElement | null,
      onClose: closeExemplarMenu,
    });
  };

  /*
   * Per-series investigate menu, opened from a legend chip's magnifier
   * button. Mirrors the exemplar menu's structure (fixed position clamped
   * to the viewport, outside-click close, roving keyboard focus).
   */
  const showSeriesActions: boolean = props.enableSeriesActions !== false;

  const [seriesMenu, setSeriesMenu] = useState<SeriesMenuState | null>(null);

  const {
    ref: seriesMenuRef,
    isComponentVisible: isSeriesMenuVisible,
    setIsComponentVisible: setIsSeriesMenuVisible,
  } = useComponentOutsideClick(false);

  /*
   * The chip button that opened the menu, so Escape / an action click can
   * hand focus back (menu-button keyboard pattern). Outside clicks leave
   * focus where the user put it.
   */
  const seriesMenuTriggerRef: React.MutableRefObject<HTMLElement | null> =
    useRef<HTMLElement | null>(null);

  const closeSeriesMenu: VoidFunction = useCallback((): void => {
    setIsSeriesMenuVisible(false);
    setSeriesMenu(null);
    seriesMenuTriggerRef.current?.focus();
    seriesMenuTriggerRef.current = null;
  }, [setIsSeriesMenuVisible]);

  const openSeriesMenu: (
    seriesName: string,
    groupByKeys: Array<string>,
    anchor: { x: number; y: number },
    trigger?: HTMLElement | null,
  ) => void = useCallback(
    (
      seriesName: string,
      groupByKeys: Array<string>,
      anchor: { x: number; y: number },
      trigger?: HTMLElement | null,
    ): void => {
      seriesMenuTriggerRef.current = trigger || null;
      const maxX: number =
        window.innerWidth -
        SERIES_MENU_WIDTH_PX -
        EXEMPLAR_MENU_VIEWPORT_MARGIN_PX;
      const maxY: number =
        window.innerHeight -
        SERIES_MENU_HEIGHT_PX -
        EXEMPLAR_MENU_VIEWPORT_MARGIN_PX;

      setSeriesMenu({
        seriesName,
        groupByKeys,
        position: {
          x: Math.max(
            EXEMPLAR_MENU_VIEWPORT_MARGIN_PX,
            Math.min(anchor.x, maxX),
          ),
          y: Math.max(
            EXEMPLAR_MENU_VIEWPORT_MARGIN_PX,
            Math.min(anchor.y, maxY),
          ),
        },
      });
      setIsSeriesMenuVisible(true);
    },
    [setIsSeriesMenuVisible],
  );

  // Focus the first action when the series menu opens (menu keyboard pattern).
  useEffect(() => {
    if (!seriesMenu || !isSeriesMenuVisible) {
      return;
    }
    requestAnimationFrame(() => {
      const menuElement: HTMLElement | null =
        seriesMenuRef.current as HTMLElement | null;
      menuElement?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    });
  }, [seriesMenu, isSeriesMenuVisible, seriesMenuRef]);

  const handleSeriesMenuKeyDown: (
    event: React.KeyboardEvent<HTMLDivElement>,
  ) => void = (event: React.KeyboardEvent<HTMLDivElement>): void => {
    navigateMenuWithKeyboard({
      event,
      menuElement: seriesMenuRef.current as HTMLElement | null,
      onClose: closeSeriesMenu,
    });
  };

  /*
   * The in-context investigation drawer: opened from the series menu, the
   * bucket inspector, or (in hosts) zoom bars — everything that happened
   * in one window, without leaving the page.
   */
  const [investigation, setInvestigation] = useState<{
    title: string;
    window: InBetween<Date>;
    viewData: MetricViewData;
  } | null>(null);

  // One pinned bucket inspector (chart click), portalled like the menus.
  interface BucketInspectorEntry {
    name: string;
    // The series' name as the chart keeps it, for writing its value.
    seriesName: string;
    value: number;
  }
  const [bucketInspector, setBucketInspector] = useState<{
    title: string;
    bucketStart: Date;
    bucketEnd: Date;
    entries: Array<BucketInspectorEntry>;
    hiddenCount: number;
    formatValue: (value: number, seriesName: string) => string;
    position: { x: number; y: number };
  } | null>(null);

  const {
    ref: bucketInspectorRef,
    isComponentVisible: isBucketInspectorVisible,
    setIsComponentVisible: setIsBucketInspectorVisible,
  } = useComponentOutsideClick(false);

  /*
   * Whether the inspector has been pressed since it opened. The click that
   * opens it can be the first half of a double-click: with no zoom to
   * reset, a chart acts on a click at once (see useDeferredChartClick).
   * Clamped into the viewport, the inspector then opens under the pointer,
   * and the rest of that double-click landed on it: the second press
   * selected the word under the pointer, and its click pressed whatever
   * button was there ("Investigate this moment" opened the drawer). Until
   * a press of its own, the inspector ignores presses and clicks counted
   * past the first (event.detail), which can only be that rest.
   */
  const bucketInspectorPressedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const closeBucketInspector: VoidFunction = useCallback((): void => {
    setIsBucketInspectorVisible(false);
    setBucketInspector(null);
  }, [setIsBucketInspectorVisible]);

  /*
   * The double-click reset the charts below end up with (see
   * resolveChartTimeRangeZoom): this component's host's, or else the
   * page's. The inspector hands it on when the rest of a double-click
   * lands on it instead of on the chart.
   */
  const pageZoom: ChartTimeRangeZoomContextValue | null =
    useChartTimeRangeZoom();
  const chartsTimeRangeReset: (() => void) | undefined =
    resolveChartTimeRangeZoom({
      onTimeRangeSelect: props.onTimeRangeSelect,
      onTimeRangeReset: props.onTimeRangeReset,
      isTimeAxis: true,
      pageZoom: pageZoom,
    }).onTimeRangeReset;

  const openBucketInspector: (input: {
    title: string;
    bucketStart: Date;
    bucketEnd: Date;
    valuesAtBucket: Record<string, number | string>;
    seriesNames: Array<string>;
    formatValue: (value: number, seriesName: string) => string;
    /*
     * A series' value as the chart's tooltip writes it, by the name the
     * chart draws it with: to the figures its axis's ticks are written
     * with, when the chart steps that axis itself (issue #10079).
     */
    formatValueAsDrawn?:
      | ((drawnName: string, value: number) => string)
      | undefined;
  }) => void = useCallback(
    (input: {
      title: string;
      bucketStart: Date;
      bucketEnd: Date;
      valuesAtBucket: Record<string, number | string>;
      seriesNames: Array<string>;
      formatValue: (value: number, seriesName: string) => string;
      formatValueAsDrawn?:
        | ((drawnName: string, value: number) => string)
        | undefined;
    }): void => {
      /*
       * Highest value first — the same "which series is spiking?"
       * ordering the hover tooltip uses, but pinned.
       */
      const entries: Array<BucketInspectorEntry> = input.seriesNames
        .map((seriesName: string): BucketInspectorEntry | null => {
          /*
           * The chart keys a moment's values by the names it draws, the
           * reader's (getChartsForReader); each row says that name too.
           */
          const name: string = getSeriesNameForReader(seriesName, translator);
          const value: unknown =
            input.valuesAtBucket[name] ?? input.valuesAtBucket[seriesName];
          return typeof value === "number" && Number.isFinite(value)
            ? { name, seriesName, value }
            : null;
        })
        .filter((entry: BucketInspectorEntry | null): boolean => {
          return entry !== null;
        })
        .map((entry: BucketInspectorEntry | null): BucketInspectorEntry => {
          return entry as BucketInspectorEntry;
        })
        .sort((a: BucketInspectorEntry, b: BucketInspectorEntry): number => {
          return b.value - a.value;
        });

      const pointer: { x: number; y: number } = lastPointerPositionRef.current;
      const formatValueAsDrawn:
        | ((drawnName: string, value: number) => string)
        | undefined = input.formatValueAsDrawn;
      const maxX: number =
        window.innerWidth -
        BUCKET_INSPECTOR_WIDTH_PX -
        EXEMPLAR_MENU_VIEWPORT_MARGIN_PX;
      const maxY: number =
        window.innerHeight -
        BUCKET_INSPECTOR_HEIGHT_PX -
        EXEMPLAR_MENU_VIEWPORT_MARGIN_PX;

      bucketInspectorPressedRef.current = false;
      setBucketInspector({
        title: input.title,
        bucketStart: input.bucketStart,
        bucketEnd: input.bucketEnd,
        entries: entries.slice(0, BUCKET_INSPECTOR_MAX_ROWS),
        hiddenCount: Math.max(0, entries.length - BUCKET_INSPECTOR_MAX_ROWS),
        // As the tooltip wrote them a moment before the click.
        formatValue: formatValueAsDrawn
          ? (value: number, seriesName: string): string => {
              return formatValueAsDrawn(
                getSeriesNameForReader(seriesName, translator),
                value,
              );
            }
          : input.formatValue,
        position: {
          x: Math.max(
            EXEMPLAR_MENU_VIEWPORT_MARGIN_PX,
            Math.min(pointer.x, maxX),
          ),
          y: Math.max(
            EXEMPLAR_MENU_VIEWPORT_MARGIN_PX,
            Math.min(pointer.y, maxY),
          ),
        },
      });
      setIsBucketInspectorVisible(true);
    },
    [setIsBucketInspectorVisible, translator],
  );

  const investigateBucket: VoidFunction = useCallback((): void => {
    if (!bucketInspector) {
      return;
    }
    const widthMs: number =
      bucketInspector.bucketEnd.getTime() -
      bucketInspector.bucketStart.getTime();
    const padMs: number = Math.max(
      0,
      (MIN_INVESTIGATION_WINDOW_MS - widthMs) / 2,
    );
    setInvestigation({
      title: bucketInspector.title,
      window: new InBetween<Date>(
        new Date(bucketInspector.bucketStart.getTime() - padMs),
        new Date(bucketInspector.bucketEnd.getTime() + padMs),
      ),
      viewData: props.metricViewData,
    });
    closeBucketInspector();
  }, [bucketInspector, closeBucketInspector, props.metricViewData]);

  const getScopedViewDataForSeries: (
    menuState: SeriesMenuState,
  ) => SeriesScopedViewData = (
    menuState: SeriesMenuState,
  ): SeriesScopedViewData => {
    return scopeViewDataToSeries({
      metricViewData: props.metricViewData,
      seriesName: menuState.seriesName,
      groupByKeys: menuState.groupByKeys,
    });
  };

  /*
   * Resolve `resource.service.name` filters (including ones the series
   * scoping just added) to Service ObjectIDs — the value logs/traces/
   * exceptions actually store in primaryEntityId. Best-effort and cached;
   * an empty mapping degrades to attribute passthrough downstream.
   */
  const resolveScopedServiceIds: (scopedViewData: MetricViewData) => Promise<{
    serviceIdsByName: Dictionary<string> | undefined;
    serviceIds: Array<string>;
  }> = async (
    scopedViewData: MetricViewData,
  ): Promise<{
    serviceIdsByName: Dictionary<string> | undefined;
    serviceIds: Array<string>;
  }> => {
    const extraction: MetricScopeFilterExtraction =
      extractScopeFiltersFromQueryConfigs(scopedViewData.queryConfigs || []);

    if (extraction.serviceNames.length === 0) {
      return { serviceIdsByName: undefined, serviceIds: [] };
    }

    const serviceIdsByName: Dictionary<string> = await resolveServiceIdsByNames(
      extraction.serviceNames,
    );

    const resolvedIds: Array<string> = extraction.serviceNames
      .map((serviceName: string): string => {
        return serviceIdsByName[serviceName] || "";
      })
      .filter((serviceId: string): boolean => {
        return serviceId !== "";
      });

    /*
     * All-or-nothing, matching the pivot ladder in
     * buildCrossSignalScopeFromMetricViewData: filtering exceptions to
     * only the RESOLVED subset of several service names would silently
     * hide the unresolved services' exceptions while claiming to show
     * "the" scoped list — better to carry nothing and report the drop.
     */
    const serviceIds: Array<string> =
      resolvedIds.length === extraction.serviceNames.length ? resolvedIds : [];

    return { serviceIdsByName, serviceIds };
  };

  /*
   * SPA navigation with query params. Navigation.navigate(URL) is a full
   * page load (window.location.href), which throws away the router state
   * on every pivot — a Route goes through the router hook instead. Values
   * are pre-encoded because Route.addQueryParams concatenates verbatim;
   * "~" is escaped by hand because encodeURIComponent leaves it alone and
   * Route's character whitelist rejects it.
   */
  const navigateWithQueryParams: (
    pageMap: PageMap,
    params: Dictionary<string>,
  ) => void = (pageMap: PageMap, params: Dictionary<string>): void => {
    const route: Route = new Route(
      RouteUtil.populateRouteParams(RouteMap[pageMap]!).toString(),
    );
    const encodedParams: Dictionary<string> = {};
    for (const paramName of Object.keys(params)) {
      encodedParams[paramName] = encodeURIComponent(
        params[paramName] as string,
      ).replace(/~/g, "%7E");
    }
    if (Object.keys(encodedParams).length > 0) {
      route.addQueryParams(encodedParams);
    }
    Navigation.navigate(route);
  };

  const getChartWindowFallbackParams: () => Dictionary<string> =
    (): Dictionary<string> => {
      if (!exemplarWindow) {
        return {};
      }
      return {
        range: TimeRange.CUSTOM,
        start: OneUptimeDate.toString(exemplarWindow.startValue),
        end: OneUptimeDate.toString(exemplarWindow.endValue),
      };
    };

  const navigateSeriesToSignal: (
    menuState: SeriesMenuState,
    target: "logs" | "traces",
  ) => Promise<void> = async (
    menuState: SeriesMenuState,
    target: "logs" | "traces",
  ): Promise<void> => {
    const { scopedViewData }: SeriesScopedViewData =
      getScopedViewDataForSeries(menuState);

    const pageMap: PageMap =
      target === "traces" ? PageMap.TRACES : PageMap.LOGS;

    try {
      const {
        serviceIdsByName,
      }: { serviceIdsByName: Dictionary<string> | undefined } =
        await resolveScopedServiceIds(scopedViewData);

      const pivot: CrossSignalQueryParams = buildMetricExplorerPivotParams({
        target,
        metricViewData: scopedViewData,
        serviceIdsByName,
      });

      navigateWithQueryParams(pageMap, pivot.params);
    } catch {
      // Degraded pivot: land on the target explorer in the chart's window.
      navigateWithQueryParams(pageMap, getChartWindowFallbackParams());
    }
  };

  const navigateSeriesToExceptions: (
    menuState: SeriesMenuState,
  ) => Promise<void> = async (menuState: SeriesMenuState): Promise<void> => {
    const { scopedViewData }: SeriesScopedViewData =
      getScopedViewDataForSeries(menuState);

    try {
      const { serviceIds }: { serviceIds: Array<string> } =
        await resolveScopedServiceIds(scopedViewData);

      const pivot: CrossSignalQueryParams = buildSeriesExceptionsPivotParams({
        metricViewData: scopedViewData,
        serviceIds,
      });

      navigateWithQueryParams(PageMap.EXCEPTIONS_UNRESOLVED, pivot.params);
    } catch {
      // Window-only fallback, same shape as the logs/traces catch above.
      navigateWithQueryParams(
        PageMap.EXCEPTIONS_UNRESOLVED,
        getChartWindowFallbackParams(),
      );
    }
  };

  const openSeriesInExplorer: (menuState: SeriesMenuState) => void = (
    menuState: SeriesMenuState,
  ): void => {
    /*
     * An "(unset)" label narrows via the is-empty operator (IsNull), which
     * the explorer URL grammar cannot carry (attributes serialize as
     * string/number/boolean only), so the opened view is wider than the
     * menu promised for that one case.
     */
    const { scopedViewData }: SeriesScopedViewData =
      getScopedViewDataForSeries(menuState);

    ExplorerLink.openInExplorer(scopedViewData);
  };

  const applySeriesFilter: (menuState: SeriesMenuState) => void = (
    menuState: SeriesMenuState,
  ): void => {
    const { scopedViewData, didNarrow }: SeriesScopedViewData =
      getScopedViewDataForSeries(menuState);
    if (didNarrow && props.onQueryConfigsChange) {
      props.onQueryConfigsChange(scopedViewData.queryConfigs);
    }
  };

  const openSeriesResource: (
    target: SeriesResourceTarget,
  ) => Promise<void> = async (target: SeriesResourceTarget): Promise<void> => {
    const modelId: string | null = await resolveSeriesResourceModelId(target);

    const pageMapByKind: Record<SeriesResourceTarget["kind"], PageMap> = {
      host: PageMap.HOST_VIEW,
      service: PageMap.SERVICE_VIEW,
      kubernetesCluster: PageMap.KUBERNETES_CLUSTER_VIEW,
      networkDevice: PageMap.NETWORK_DEVICE_VIEW,
    };

    if (!modelId) {
      // Nothing in this project matches the series label — stay put.
      return;
    }

    try {
      const route: Route = RouteUtil.populateRouteParams(
        RouteMap[pageMapByKind[target.kind]]!,
        { modelId },
      );
      Navigation.navigate(route);
    } catch {
      // Unroutable id (route path chars) — leave the user where they are.
    }
  };

  const navigateToExemplarTrace: (exemplar: ExemplarPoint) => void = (
    exemplar: ExemplarPoint,
  ): void => {
    const route: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.TRACE_VIEW]!,
      {
        modelId: exemplar.traceId,
      },
    );

    const queryParams: Dictionary<string> =
      getExemplarTraceQueryParams(exemplar);

    if (Object.keys(queryParams).length > 0) {
      const routeWithQuery: Route = new Route(route.toString());
      routeWithQuery.addQueryParams(queryParams);
      Navigation.navigate(routeWithQuery);
    } else {
      Navigation.navigate(route);
    }
  };

  const navigateToExemplarLogs: (exemplar: ExemplarPoint) => void = (
    exemplar: ExemplarPoint,
  ): void => {
    const pivot: CrossSignalQueryParams = buildExemplarLogsPivotParams({
      traceId: exemplar.traceId,
      exemplarTime: exemplar.x,
      chartWindow: exemplarWindow,
    });

    const route: Route = RouteUtil.populateRouteParams(RouteMap[PageMap.LOGS]!);
    const currentUrl: URL = Navigation.getCurrentURL();
    const targetUrl: URL = new URL(
      currentUrl.protocol,
      currentUrl.hostname,
      route,
    );

    for (const paramName of Object.keys(pivot.params)) {
      targetUrl.addQueryParam(
        paramName,
        pivot.params[paramName] as string,
        true,
      );
    }

    Navigation.navigate(targetUrl);
  };

  type GetChartXAxisTypeFunction = () => XAxisType;

  const getChartXAxisType: GetChartXAxisTypeFunction = (): XAxisType => {
    if (
      props.metricViewData.startAndEndDate?.startValue &&
      props.metricViewData.startAndEndDate?.endValue
    ) {
      const hourDifference: number = OneUptimeDate.getHoursBetweenTwoDates(
        props.metricViewData.startAndEndDate.startValue as Date,
        props.metricViewData.startAndEndDate.endValue as Date,
      );

      if (hourDifference <= 24) {
        return XAxisType.Time;
      }
    }

    return XAxisType.Date;
  };

  /*
   * The grid step for every panel: the interval the ROWS were bucketed at,
   * not one re-guessed from the window's length.
   *
   * These charts plot server-side buckets, so a slot is only meaningful if
   * it corresponds to one. Left to XAxisUtil's duration ladder the two drift
   * apart in both directions — see XAxisOptions.precision — and the drift is
   * what the alert Metrics tab was showing: a 5-minute snapshot drew a
   * 30-second grid over one-minute rows, so every other slot was blank and
   * the axis ran a full minute past the last real point.
   *
   * `props.aggregationInterval` is the interval the query was actually
   * pinned to, which is what a host that aligned its window has (aligning
   * floors the start, and the derivation must stay on the RAW window or a
   * window sitting on a tier boundary changes resolution). Hosts that render
   * MetricCharts directly do not align, so deriving from their window
   * reproduces the same answer the server did.
   */
  const getChartGridPrecision: () => XAxisPrecision | undefined = ():
    | XAxisPrecision
    | undefined => {
    const startDate: Date | undefined = props.metricViewData.startAndEndDate
      ?.startValue as Date | undefined;
    const endDate: Date | undefined = props.metricViewData.startAndEndDate
      ?.endValue as Date | undefined;

    if (!startDate || !endDate) {
      return undefined;
    }

    const interval: AggregationInterval =
      AggregationIntervalUtil.getAggregationIntervalForWindow({
        startDate: startDate,
        endDate: endDate,
        aggregationInterval: props.aggregationInterval,
      });

    return XAxisUtil.getPrecisionForAggregationInterval(interval);
  };

  /*
   * Write a new Top-N onto every member query of a panel. Preferred path:
   * hand the parent a full replacement queryConfigs array (persists
   * `metricQueryData.topN` and triggers the parent's fetch). Fallback when
   * no parent hook is wired (read-only chart surfaces): register transient
   * overrides that Utils/Metrics.fetchResults applies on the NEXT fetch.
   */
  const writePanelTopN: (
    members: Array<PanelMember>,
    topN: number | undefined,
  ) => void = (members: Array<PanelMember>, topN: number | undefined): void => {
    if (props.onQueryConfigsChange) {
      const memberIndexes: Set<number> = new Set<number>(
        members.map((member: PanelMember) => {
          return member.queryConfigIndex;
        }),
      );
      const updatedQueryConfigs: Array<MetricQueryConfigData> =
        props.metricViewData.queryConfigs.map(
          (queryConfig: MetricQueryConfigData, index: number) => {
            if (!memberIndexes.has(index)) {
              return queryConfig;
            }
            return {
              ...queryConfig,
              metricQueryData: {
                ...queryConfig.metricQueryData,
                topN,
              },
            };
          },
        );
      props.onQueryConfigsChange(updatedQueryConfigs);
      return;
    }

    for (const member of members) {
      MetricUtil.setQueryTopNOverride(
        MetricUtil.getQueryConfigTopNKey(
          member.queryConfig,
          member.queryConfigIndex,
          props.topNOverrideScope,
        ),
        topN,
      );
    }
  };

  /*
   * Shared display pipeline for one chart's series: rank by the active
   * value stat (so breaching series are retained by the Top-N cut), apply
   * the user's search filter, hidden set, and Top-N cap, then restore a
   * stable natural-name order (colors are assigned by chart-series
   * position, so a value-ordered chart would reshuffle every series'
   * color whenever the ranking changed on refresh). Also builds the
   * controls panel. Used by query panels and formula charts alike.
   */
  const buildSeriesPresentation: (input: {
    chartId: string;
    allSeries: Array<SeriesPoint>;
    effectiveTopN: number;
    makeResolveColor: (
      displayableSeries: Array<SeriesPoint>,
    ) => SeriesColorResolver;
    hasColorCustomization: boolean;
    unitLabel: string;
    secondAxisUnitLabel?: string | undefined;
    ownScaleUnitLabels?: Array<string> | undefined;
    axisOfSeries?: ((seriesName: string) => OverlayAxis) | undefined;
    valueFormatter: (value: number, seriesName: string) => string;
    onShowAllToggled?: ((nextShowAll: boolean) => void) | undefined;
    onTopNChange?: ((topN: number) => void) | undefined;
    serverTotalGroups?: number | undefined;
    serverTruncatedWithoutTopK?: boolean | undefined;
    warningElement?: ReactElement | undefined;
    onInvestigateSeries?:
      | ((
          seriesName: string,
          anchor: { x: number; y: number },
          trigger: HTMLElement | null,
        ) => void)
      | undefined;
    investigatedSeriesName?: string | null | undefined;
    // What the series are grouped by, and whether the chart is a short one.
    groupByKeys: Array<string>;
    isShort: boolean;
  }) => {
    displayableSeries: Array<SeriesPoint>;
    colorsOverride: Array<ChartColorValue> | undefined;
    seriesControls: ReactElement | undefined;
  } = (input: {
    chartId: string;
    allSeries: Array<SeriesPoint>;
    effectiveTopN: number;
    makeResolveColor: (
      displayableSeries: Array<SeriesPoint>,
    ) => SeriesColorResolver;
    hasColorCustomization: boolean;
    unitLabel: string;
    secondAxisUnitLabel?: string | undefined;
    ownScaleUnitLabels?: Array<string> | undefined;
    axisOfSeries?: ((seriesName: string) => OverlayAxis) | undefined;
    valueFormatter: (value: number, seriesName: string) => string;
    onShowAllToggled?: ((nextShowAll: boolean) => void) | undefined;
    onTopNChange?: ((topN: number) => void) | undefined;
    serverTotalGroups?: number | undefined;
    serverTruncatedWithoutTopK?: boolean | undefined;
    warningElement?: ReactElement | undefined;
    onInvestigateSeries?:
      | ((
          seriesName: string,
          anchor: { x: number; y: number },
          trigger: HTMLElement | null,
        ) => void)
      | undefined;
    investigatedSeriesName?: string | null | undefined;
    groupByKeys: Array<string>;
    isShort: boolean;
  }): {
    displayableSeries: Array<SeriesPoint>;
    colorsOverride: Array<ChartColorValue> | undefined;
    seriesControls: ReactElement | undefined;
  } => {
    /*
     * A short chart has no search box, and no legend for a series with none
     * beside it to be told apart from. What was typed or hidden while the
     * widget was taller does not go on filtering it there, with no way back.
     */
    const storedControls: SeriesControlsState = getControls(input.chartId);
    const controls: SeriesControlsState = input.isShort
      ? {
          ...storedControls,
          searchQuery: "",
          hiddenSeries:
            input.allSeries.length > 1
              ? storedControls.hiddenSeries
              : new Set<string>(),
        }
      : storedControls;
    const rankingStat: SeriesValueStat = getRankingStat(controls.sortBy);
    const rankedSeries: Array<SeriesPoint> = sortSeriesForDisplay(
      input.allSeries,
      rankingStat,
    );

    const totalSeries: number = rankedSeries.length;
    const isShowAllActive: boolean =
      controls.showAllSeries || input.effectiveTopN >= SHOW_ALL_SERIES_TOP_N;
    const serverHasMoreSeries: boolean =
      input.serverTotalGroups !== undefined &&
      input.serverTotalGroups > totalSeries;
    const needsTopN: boolean =
      totalSeries > input.effectiveTopN || serverHasMoreSeries;

    let displayableSeries: Array<SeriesPoint> = rankedSeries;

    if (controls.searchQuery.trim() !== "") {
      const q: string = controls.searchQuery.toLowerCase();
      displayableSeries = displayableSeries.filter((s: SeriesPoint) => {
        return isSeriesFoundBySearch(s.seriesName, q, translator);
      });
    }

    if (controls.hiddenSeries.size > 0) {
      displayableSeries = displayableSeries.filter((s: SeriesPoint) => {
        return !controls.hiddenSeries.has(s.seriesName);
      });
    }

    const topNCutApplied: boolean =
      totalSeries > input.effectiveTopN && !isShowAllActive;

    if (topNCutApplied) {
      displayableSeries = displayableSeries.slice(0, input.effectiveTopN);
    }

    displayableSeries = displayableSeries.slice().sort(compareSeriesByName);

    const resolveColor: SeriesColorResolver =
      input.makeResolveColor(displayableSeries);

    const colorsOverride: Array<ChartColorValue> | undefined =
      input.hasColorCustomization
        ? displayableSeries.map((s: SeriesPoint, i: number) => {
            return resolveColor(s.seriesName, i);
          })
        : undefined;

    const hiddenFromTopN: number = topNCutApplied
      ? Math.max(0, totalSeries - input.effectiveTopN)
      : 0;

    const onToggleShowAll: () => void = (): void => {
      const nextShowAll: boolean = !isShowAllActive;
      updateControls(input.chartId, { showAllSeries: nextShowAll });
      input.onShowAllToggled?.(nextShowAll);
    };

    /*
     * The controls panel doubles as the chart's reserved meta slot (unit
     * badge, series count, truncation banners) and its legend, so it
     * renders whenever the chart has series at all — single-series charts
     * just skip the search/sort toolbar inside it. In a short chart it is the
     * legend alone, for more than one series.
     */
    const showControls: boolean = input.isShort
      ? totalSeries > 1 ||
        serverHasMoreSeries ||
        Boolean(input.serverTruncatedWithoutTopK)
      : totalSeries > 0 ||
        serverHasMoreSeries ||
        Boolean(input.serverTruncatedWithoutTopK) ||
        Boolean(input.warningElement);

    const seriesControls: ReactElement | undefined = showControls
      ? renderSeriesControls({
          translator: translator,
          isCompact: props.isCompact,
          isShort: input.isShort,
          groupByKeys: input.groupByKeys,
          chartId: input.chartId,
          controls,
          updateControls,
          fullSeries: rankedSeries,
          displayableSeries,
          totalSeries,
          hiddenFromTopN,
          needsTopN,
          effectiveTopN: input.effectiveTopN,
          isShowAllActive,
          onToggleShowAll,
          onTopNChange: input.onTopNChange,
          serverTotalGroups: input.serverTotalGroups,
          serverTruncatedWithoutTopK: input.serverTruncatedWithoutTopK,
          resolveColor,
          warningElement: input.warningElement,
          unitLabel: input.unitLabel,
          secondAxisUnitLabel: input.secondAxisUnitLabel,
          ownScaleUnitLabels: input.ownScaleUnitLabels,
          axisOfSeries: input.axisOfSeries,
          valueFormatter: input.valueFormatter,
          onInvestigateSeries: input.onInvestigateSeries,
          investigatedSeriesName: input.investigatedSeriesName,
        })
      : undefined;

    return { displayableSeries, colorsOverride, seriesControls };
  };

  type GetChartsFunction = () => Array<Chart>;

  const getCharts: GetChartsFunction = (): Array<Chart> => {
    const charts: Array<Chart> = [];

    if (!props.metricResults) {
      return [];
    }

    /*
     * Group queries into chart panels. Normally one query = one panel;
     * a query flagged `overlayWithPreviousQuery` chains onto the
     * previous query's panel so both plot on shared axes. Panel (and
     * per-chart state) identity comes from the FIRST member's stable id,
     * so removing/reordering queries doesn't transfer one chart's
     * hidden-series/search state to another.
     */
    const usedChartIds: Set<string> = new Set<string>();
    const panels: Array<ChartPanel> = [];
    let previousPanel: ChartPanel | null = null;

    props.metricViewData.queryConfigs.forEach(
      (queryConfig: MetricQueryConfigData, queryConfigIndex: number) => {
        const result: AggregatedResult | undefined =
          props.metricResults[queryConfigIndex];
        if (!result) {
          previousPanel = null;
          return;
        }

        const metricType: MetricType | undefined = findMetricType(
          props.metricTypes,
          queryConfig.metricQueryData.filterData.metricName?.toString(),
        );

        const member: PanelMember = {
          queryConfig,
          queryConfigIndex,
          result,
          series: buildQuerySeries(queryConfig, result),
          unit:
            queryConfig.metricAliasData?.legendUnit || metricType?.unit || "",
          isUnitTyped:
            props.areUnitsTyped === true &&
            isTypedUnit(
              queryConfig.metricAliasData?.legendUnit,
              metricType?.unit,
            ),
          metricName:
            queryConfig.metricQueryData.filterData.metricName?.toString() || "",
        };

        if (queryConfig.overlayWithPreviousQuery === true && previousPanel) {
          previousPanel.members.push(member);
          return;
        }

        const panel: ChartPanel = {
          id: dedupeChartId(
            getStableQueryChartId(queryConfig, queryConfigIndex),
            usedChartIds,
          ),
          members: [member],
        };
        panels.push(panel);
        previousPanel = panel;
      },
    );

    /*
     * The formulas' charts come after the queries' (below), one for each
     * that has a result, and share the widget's height with them.
     */
    const formulaChartCount: number = (
      props.metricViewData.formulaConfigs || []
    ).filter((_config: MetricFormulaConfigData, index: number): boolean => {
      return Boolean(
        props.metricResults[props.metricViewData.queryConfigs.length + index],
      );
    }).length;
    const isShort: boolean = getChartRoom({
      heightInPx: props.widgetHeightInPx,
      widthInPx: props.widgetWidthInPx,
      chartCount: panels.length + formulaChartCount,
    }).isShort;

    for (const panel of panels) {
      const members: Array<PanelMember> = panel.members;
      const firstMember: PanelMember = members[0]!;
      const firstQuery: MetricQueryConfigData = firstMember.queryConfig;

      applyPanelSeriesNaming(members);

      /*
       * Each overlaid query is read on one of the chart's value axes
       * (MetricQueryOverlay.readChartAxes): the first, in the chart's first
       * query's unit (issue #9961), or, for a query in a unit of another
       * kind, a second axis on the right, in the unit of the first such
       * query (issue #10042). One in another unit of its axis's kind -
       * megabytes on an axis in gigabytes - is converted into the axis's
       * unit, so its line, its values and its warning and critical lines
       * read right there. Only a third kind of unit fits neither axis: it is
       * drawn to a scale of its own, with no axis, one per kind of unit, in
       * the unit of its kind's first query (issue #10080), and the chart says
       * so (unitMismatchWarning, the legend's "Own scale").
       */
      const panelAxes: PanelAxes = getPanelAxes(members);
      const readingOf: (member: PanelMember) => OverlayAxisReading = (
        member: PanelMember,
      ): OverlayAxisReading => {
        return panelAxes.readingByMember.get(member)!;
      };
      // The own scale a member is drawn to, when it fits neither axis.
      const ownScaleOf: (member: PanelMember) => number | undefined = (
        member: PanelMember,
      ): number | undefined => {
        const reading: OverlayAxisReading = readingOf(member);

        return reading.axis === OverlayAxis.OwnScale
          ? reading.ownScale
          : undefined;
      };

      for (const member of members) {
        const reading: OverlayAxisReading = readingOf(member);

        if (reading.fit === OverlayUnitFit.Converted) {
          member.series = toChartUnitSeries(member.series, reading);
        }
      }

      /*
       * The panel's group-by keys (union across overlaid queries) — what
       * the investigate menu parses series names against.
       */
      const panelGroupByKeys: Array<string> = [];
      for (const member of members) {
        for (const key of member.queryConfig.metricQueryData
          .groupByAttributeKeys || []) {
          if (key && !panelGroupByKeys.includes(key)) {
            panelGroupByKeys.push(key);
          }
        }
      }

      /*
       * Merged panel series + owner lookup (which member query a series
       * came from) — the owner drives per-series color pins and threshold
       * attribution for overlay panels.
       */
      const panelSeries: Array<SeriesPoint> = [];
      const seriesOwnerByName: Map<string, PanelMember> = new Map<
        string,
        PanelMember
      >();
      for (const member of members) {
        for (const series of member.series) {
          panelSeries.push(series);
          seriesOwnerByName.set(series.seriesName, member);
        }
      }

      /*
       * Per-panel singletons resolve first-query-wins: chart type, x-axis
       * aggregation, display unit / y-axis formatter, and the percent-scale
       * heuristics below all come from the panel's first query.
       */
      const xAxisAggregationType: XAxisAggregateType =
        getXAxisAggregationTypeForQuery(firstQuery);
      const chartType: ChartType = getChartTypeForConfig(firstQuery.chartType);

      const unit: string = firstMember.unit;
      const queryMetricName: string = firstMember.metricName;

      /*
       * Show "%" on the y-axis legend for any percent-like metric — both
       * OTel ratio names (`.utilization`, `.ratio`, …) reported with unit "1"
       * and explicit percent units like "%", "percent", "percentage", "pct".
       * Otherwise keep the raw unit code so other axes (e.g. "By", "ms") look
       * unchanged.
       */
      const isFractionScale: boolean =
        unit === "1" && ValueFormatter.isFractionMetric(queryMetricName);
      const isPercentChart: boolean =
        isFractionScale || ValueFormatter.isPercentUnit(unit);
      const yAxisLegend: string = isPercentChart ? "%" : unit;
      let yAxisMin: YScaleMaxMin = "auto";
      let yAxisMax: YScaleMaxMin = "auto";

      /*
       * The second value axis, on the right, when a member is in a unit of
       * another kind: written in its lead's unit, with its own percent
       * scale when that unit is a percent or a 0-1 fraction.
       */
      const secondAxisLead: PanelMember | undefined = panelAxes.secondAxisLead;
      const secondAxisUnit: string = secondAxisLead?.unit || "";
      const isSecondAxisFractionScale: boolean = Boolean(
        secondAxisLead &&
          secondAxisUnit === "1" &&
          ValueFormatter.isFractionMetric(secondAxisLead.metricName),
      );
      const isSecondAxisPercent: boolean = Boolean(
        secondAxisLead &&
          (isSecondAxisFractionScale ||
            ValueFormatter.isPercentUnit(secondAxisUnit)),
      );
      let secondYAxisMin: YScaleMaxMin = "auto";
      let secondYAxisMax: YScaleMaxMin = "auto";

      // How each axis writes a value: in its lead's unit.
      const firstAxisValueFormatter: ValueAxisFormatter =
        getMemberValueFormatter(firstMember, translator.language);
      const secondAxisValueFormatter: ValueAxisFormatter | undefined =
        secondAxisLead
          ? getMemberValueFormatter(secondAxisLead, translator.language)
          : undefined;
      // And each own scale, in its lead's unit (issue #10080).
      const ownScaleValueFormatters: Array<ValueAxisFormatter> =
        panelAxes.ownScaleLeads.map(
          (ownScaleLead: PanelMember): ValueAxisFormatter => {
            return getMemberValueFormatter(ownScaleLead, translator.language);
          },
        );

      /*
       * How a member's values are written - its line's ticks, its chips, its
       * tooltip and its moment's values - and the axis it is drawn against:
       * its axis's way, or its own scale's for a member that fits neither
       * axis.
       */
      const getMemberAxisValueFormatter: (
        member: PanelMember,
      ) => ValueAxisFormatter = (member: PanelMember): ValueAxisFormatter => {
        const reading: OverlayAxisReading = readingOf(member);
        const ownScale: number | undefined = ownScaleOf(member);

        if (ownScale !== undefined) {
          return (
            ownScaleValueFormatters[ownScale] ||
            getMemberValueFormatter(member, translator.language)
          );
        }

        return reading.axis === OverlayAxis.Second && secondAxisValueFormatter
          ? secondAxisValueFormatter
          : firstAxisValueFormatter;
      };

      /*
       * Thresholds concatenate across the panel: every overlaid query's
       * warning/critical lines render, each formatted in the unit its
       * values are drawn in - its axis's, for a query converted into it -
       * and drawn against its query's axis, or to its own scale.
       */
      const referenceLines: Array<ChartReferenceLineProps> = [];
      for (const member of members) {
        const reading: OverlayAxisReading = readingOf(member);
        const ownScale: number | undefined = ownScaleOf(member);
        const isOnSecondAxis: boolean =
          reading.axis === OverlayAxis.Second && Boolean(secondAxisLead);
        const axisLead: PanelMember =
          ownScale !== undefined
            ? panelAxes.ownScaleLeads[ownScale] || member
            : isOnSecondAxis && secondAxisLead
              ? secondAxisLead
              : firstMember;
        const isConverted: boolean = reading.fit === OverlayUnitFit.Converted;
        const drawnUnit: string = isConverted ? axisLead.unit : member.unit;
        const drawnFormatterOptions: ValueFormatterOptions = {
          metricName: isConverted ? axisLead.metricName : member.metricName,
          language: translator.language,
        };
        const inDrawnUnit: (value: number | undefined) => number | undefined = (
          value: number | undefined,
        ): number | undefined => {
          return typeof value === "number"
            ? MetricQueryOverlay.toChartUnit(value, reading)
            : value;
        };
        const onMemberAxis: (
          lines: Array<ChartReferenceLineProps>,
        ) => Array<ChartReferenceLineProps> = (
          lines: Array<ChartReferenceLineProps>,
        ): Array<ChartReferenceLineProps> => {
          if (ownScale !== undefined) {
            return lines.map(
              (line: ChartReferenceLineProps): ChartReferenceLineProps => {
                return { ...line, ownScaleId: getOwnScaleId(ownScale) };
              },
            );
          }

          return isOnSecondAxis
            ? lines.map(
                (line: ChartReferenceLineProps): ChartReferenceLineProps => {
                  return { ...line, isOnSecondYAxis: true };
                },
              )
            : lines;
        };
        const warningThreshold: number | undefined = inDrawnUnit(
          member.queryConfig.warningThreshold,
        );
        const criticalThreshold: number | undefined = inDrawnUnit(
          member.queryConfig.criticalThreshold,
        );

        referenceLines.push(
          ...onMemberAxis([
            ...buildThresholdReferenceLines({
              warningThreshold: warningThreshold,
              criticalThreshold: criticalThreshold,
              unit: drawnUnit,
              formatterOptions: drawnFormatterOptions,
              extendsDomain: props.thresholdLinesExtendAxis,
            }),
            ...buildMetricChartThresholdLines({
              /*
               * A line with no unit of its own is in its query's unit, so a
               * converted query's is converted as its values are. A line
               * with a unit is converted into its axis's by the builder.
               */
              thresholds: isConverted
                ? (props.thresholds || []).map(
                    (threshold: MetricChartThreshold): MetricChartThreshold => {
                      return threshold.unit
                        ? threshold
                        : {
                            ...threshold,
                            value: inDrawnUnit(threshold.value) as number,
                          };
                    },
                  )
                : props.thresholds,
              metricVariable:
                member.queryConfig.metricAliasData?.metricVariable,
              unit: drawnUnit,
              formatterOptions: drawnFormatterOptions,
              drawnValues: [warningThreshold, criticalThreshold],
            }),
          ]),
        );
      }

      /*
       * Unit safety for overlay panels: a query in a unit of another kind
       * gets the second axis, and a later one of that kind is read on it, so
       * only a third kind fits neither axis. Drawn against the left axis, it
       * stretched it (70 processes pulled a 0-1 fraction's axis up to
       * 7,000%); it is drawn to a scale of its own now, with no axis (issue
       * #10080). Its chips, its tooltip and its moment's values write its
       * values in its own unit, its chip says "Own scale", and the chart
       * says there is no axis to read its line on. Said, never blocked.
       */
      const membersOnNeitherAxis: Array<PanelMember> = members.filter(
        (member: PanelMember): boolean => {
          return ownScaleOf(member) !== undefined;
        },
      );
      /*
       * Units by the names the unit badges give them, each once, in the
       * sentence's language.
       */
      const getUnitNames: (
        unitMembers: Array<PanelMember>,
        sentence: Translator,
      ) => Array<string> = (
        unitMembers: Array<PanelMember>,
        sentence: Translator,
      ): Array<string> => {
        const names: Array<string> = [];

        for (const member of unitMembers) {
          const unitName: string =
            getUnitNameInLanguage(member.unit, sentence, {
              metricName: member.metricName,
              isTyped: member.isUnitTyped,
            }) || member.unit;

          if (unitName && !names.includes(unitName)) {
            names.push(unitName);
          }
        }

        return names;
      };
      const unitMismatchWarning: ReactElement | undefined =
        membersOnNeitherAxis.length > 0 && secondAxisLead ? (
          <HintChip variant="amber">
            <span data-testid={OVERLAY_UNIT_MISMATCH_TEST_ID}>
              {translator.translateTemplate(
                "Queries in {{units}} fit neither axis of this chart ({{axisUnits}}), so each kind of unit is drawn to a scale of its own, with no axis. Read their values in the legend and the tooltip.",
                {
                  units: composedValue((sentence: Translator): string => {
                    return formatList(
                      getUnitNames(membersOnNeitherAxis, sentence),
                      sentence,
                    );
                  }),
                  axisUnits: composedValue((sentence: Translator): string => {
                    return formatList(
                      getUnitNames([firstMember, secondAxisLead], sentence),
                      sentence,
                    );
                  }),
                },
              )}
            </span>
          </HintChip>
        ) : undefined;

      /*
       * Build metric info for the info icon modal (first query's).
       * Skip empty key/value entries. Each filter goes over as it is
       * stored, and the modal says it as one sentence with its operator in
       * the reader's language (DictionaryFilterSentence), so users can see
       * what's actually filtered.
       */
      const metricAttributes: Dictionary<unknown> = {};
      const filterAttributes: Dictionary<unknown> | undefined = firstQuery
        .metricQueryData.filterData.attributes as
        | Dictionary<unknown>
        | undefined;

      if (filterAttributes) {
        for (const key of Object.keys(filterAttributes)) {
          if (key.trim() === "") {
            continue;
          }
          /*
           * The filter as stored, for the details' sentence to say; a
           * same-key AND (#12631) as those of its filters that apply.
           */
          const value: unknown = getAppliedDictionaryFilterValue(
            filterAttributes[key],
          );
          if (value === undefined) {
            continue;
          }
          metricAttributes[key] = value;
        }
      }

      const metricInfo: ChartMetricInfo = {
        metricName: queryMetricName,
        aggregationType:
          firstQuery.metricQueryData.filterData.aggegationType?.toString() ||
          "",
        attributes:
          Object.keys(metricAttributes).length > 0
            ? metricAttributes
            : undefined,
        groupByAttribute:
          firstQuery.metricQueryData.filterData.groupByAttribute?.toString(),
        unit,
      };

      /*
       * Exemplar dots: union across the panel's members, deduped (two
       * overlaid queries of the same metric+filters share one exemplar
       * set).
       */
      const chartExemplars: Array<ExemplarPoint> = [];
      const seenExemplarKeys: Set<string> = new Set<string>();
      for (const member of members) {
        const memberExemplars: Array<ExemplarPoint> =
          exemplarsByQueryKey[getExemplarStateKey(member.queryConfig)] || [];
        // Each dot where its query's line is: on its axis, in its unit.
        const reading: OverlayAxisReading = readingOf(member);
        const ownScale: number | undefined = ownScaleOf(member);
        for (const exemplar of memberExemplars) {
          const exemplarKey: string = `${exemplar.traceId}-${exemplar.x.getTime()}-${exemplar.y}`;
          if (seenExemplarKeys.has(exemplarKey)) {
            continue;
          }
          seenExemplarKeys.add(exemplarKey);
          chartExemplars.push(
            reading.fit === OverlayUnitFit.Converted ||
              ownScale !== undefined ||
              (reading.axis === OverlayAxis.Second && secondAxisLead)
              ? {
                  ...exemplar,
                  y: MetricQueryOverlay.toChartUnit(exemplar.y, reading),
                  ...(ownScale !== undefined
                    ? { ownScaleId: getOwnScaleId(ownScale) }
                    : reading.axis === OverlayAxis.Second && secondAxisLead
                      ? { isOnSecondYAxis: true }
                      : {}),
                }
              : exemplar,
          );
        }
      }

      const chartId: string = panel.id;

      /*
       * Effective Top-N (display cap AND the server-side topK count the
       * fetch layer sends for grouped queries) — first-query-wins like the
       * other panel singletons; the write path below updates every member.
       */
      const effectiveTopN: number =
        getControls(chartId).topNOverride ??
        firstQuery.metricQueryData.topN ??
        DEFAULT_TOP_N_SERIES;

      /*
       * Server truncation metadata: totalGroups sums across members (each
       * member's grouped fetch reports its own group universe); a
       * truncated result WITHOUT totalGroups means a plain row-limit hit
       * whose completeness is unknown.
       */
      let serverTotalGroups: number | undefined = undefined;
      let serverTruncatedWithoutTopK: boolean = false;
      for (const member of members) {
        /*
         * A query whose groups are added up into one line (sumSeries,
         * #12713) has no groups of its own to page through: its line is
         * every one of them. Cut by the server's row limit, its total is
         * of some of them, and the chart says the answer was cut.
         */
        if (member.queryConfig.sumSeries) {
          if (member.result.truncated) {
            serverTruncatedWithoutTopK = true;
          }

          continue;
        }

        if (member.result.totalGroups !== undefined) {
          serverTotalGroups =
            (serverTotalGroups ?? 0) + member.result.totalGroups;
        } else if (member.result.truncated) {
          serverTruncatedWithoutTopK = true;
        }
      }

      /*
       * Per-series colors. Single-query panels keep the exact prior
       * behavior (per-group pins by "key=value" segment, then the query's
       * lead color heading the palette). Overlay panels compose: each
       * series resolves against its OWNING query's pins, the owner's lead
       * color goes to that query's first displayed series, and everything
       * else falls back to the shared palette by position.
       */
      const chartBasePalette: Array<AvailableChartColorsKeys> =
        getChartPalette(chartType);
      const hasColorCustomization: boolean = members.some(
        (member: PanelMember) => {
          return (
            Boolean(member.queryConfig.color) ||
            Object.keys(member.queryConfig.colorsByGroup || {}).length > 0
          );
        },
      );

      const makeResolveColor: (
        displayableSeries: Array<SeriesPoint>,
      ) => SeriesColorResolver = (
        displayableSeries: Array<SeriesPoint>,
      ): SeriesColorResolver => {
        if (members.length === 1) {
          const effectivePalette: Array<ChartColorValue> = firstQuery.color
            ? [firstQuery.color, ...chartBasePalette]
            : chartBasePalette;
          return (seriesName: string, index: number): ChartColorValue => {
            return resolveSeriesColor(seriesName, index, {
              colorsByGroup: firstQuery.colorsByGroup || {},
              effectivePalette,
              groupByKeys:
                firstQuery.metricQueryData.groupByAttributeKeys || [],
            });
          };
        }

        const firstDisplayIndexByOwner: Map<PanelMember, number> = new Map<
          PanelMember,
          number
        >();
        displayableSeries.forEach((series: SeriesPoint, index: number) => {
          const owner: PanelMember | undefined = seriesOwnerByName.get(
            series.seriesName,
          );
          if (owner && !firstDisplayIndexByOwner.has(owner)) {
            firstDisplayIndexByOwner.set(owner, index);
          }
        });

        return (seriesName: string, index: number): ChartColorValue => {
          const owner: PanelMember | undefined =
            seriesOwnerByName.get(seriesName);
          if (owner) {
            const pins: Record<string, string> =
              owner.queryConfig.colorsByGroup || {};
            const segments: Array<string> = splitSeriesNameIntoSegments(
              seriesName,
              owner.queryConfig.metricQueryData.groupByAttributeKeys || [],
            );
            for (const segment of segments) {
              const pinned: string | undefined = pins[segment];
              if (pinned) {
                return pinned;
              }
            }
            if (
              owner.queryConfig.color &&
              firstDisplayIndexByOwner.get(owner) === index
            ) {
              return owner.queryConfig.color;
            }
          }
          return chartBasePalette[index % chartBasePalette.length]!;
        };
      };

      /*
       * Formats a series value for the node list using the same unit and
       * precision as the axis its series is drawn against, so "52.75%" in
       * the list matches that axis and the tooltip. A previous period's
       * twin is written as its live series is.
       */
      const getSeriesOwner: (seriesName: string) => PanelMember | undefined = (
        seriesName: string,
      ): PanelMember | undefined => {
        return (
          seriesOwnerByName.get(seriesName) ||
          (seriesName.endsWith(PREVIOUS_PERIOD_SERIES_SUFFIX)
            ? seriesOwnerByName.get(
                seriesName.slice(
                  0,
                  seriesName.length - PREVIOUS_PERIOD_SERIES_SUFFIX.length,
                ),
              )
            : undefined)
        );
      };
      const seriesValueFormatter: (
        value: number,
        seriesName: string,
      ) => string = (value: number, seriesName: string): string => {
        const owner: PanelMember | undefined = getSeriesOwner(seriesName);

        return (
          owner ? getMemberAxisValueFormatter(owner) : firstAxisValueFormatter
        )(value);
      };
      // The axis a series is drawn against, on a chart with two.
      const getSeriesAxis: (seriesName: string) => OverlayAxis = (
        seriesName: string,
      ): OverlayAxis => {
        const owner: PanelMember | undefined = getSeriesOwner(seriesName);

        return owner && secondAxisLead
          ? readingOf(owner).axis
          : OverlayAxis.First;
      };

      const {
        displayableSeries,
        colorsOverride,
        seriesControls,
      }: {
        displayableSeries: Array<SeriesPoint>;
        colorsOverride: Array<ChartColorValue> | undefined;
        seriesControls: ReactElement | undefined;
      } = buildSeriesPresentation({
        chartId,
        allSeries: panelSeries,
        effectiveTopN,
        makeResolveColor,
        hasColorCustomization,
        unitLabel: unit
          ? getUnitNameInLanguage(unit, translator, {
              metricName: queryMetricName,
              isTyped: firstMember.isUnitTyped,
            })
          : "",
        secondAxisUnitLabel: secondAxisLead
          ? getUnitNameInLanguage(secondAxisUnit, translator, {
              metricName: secondAxisLead.metricName,
              isTyped: secondAxisLead.isUnitTyped,
            }) || secondAxisUnit
          : undefined,
        // Each scale of its own, by its unit's name (issue #10080).
        ownScaleUnitLabels: secondAxisLead
          ? panelAxes.ownScaleLeads.map((ownScaleLead: PanelMember): string => {
              return (
                getUnitNameInLanguage(ownScaleLead.unit, translator, {
                  metricName: ownScaleLead.metricName,
                  isTyped: ownScaleLead.isUnitTyped,
                }) || ownScaleLead.unit
              );
            })
          : [],
        axisOfSeries: secondAxisLead ? getSeriesAxis : undefined,
        valueFormatter: seriesValueFormatter,
        onShowAllToggled: (nextShowAll: boolean): void => {
          /*
           * "Show all" is a refetch concern only when the server actually
           * held series back (topK truncation) — otherwise every series
           * is already client-side and the display toggle suffices.
           * Toggling back off a lifted topN reverts to the default cap.
           */
          if (nextShowAll) {
            if (
              serverTotalGroups !== undefined &&
              serverTotalGroups > panelSeries.length
            ) {
              writePanelTopN(members, SHOW_ALL_SERIES_TOP_N);
            }
          } else if (effectiveTopN >= SHOW_ALL_SERIES_TOP_N) {
            writePanelTopN(members, undefined);
          }
        },
        onTopNChange: (topN: number): void => {
          /*
           * Without a parent write-path, also track the choice locally so
           * the selector and the display cap respond immediately (the
           * transient fetch override only applies on the next fetch).
           */
          updateControls(chartId, {
            showAllSeries: false,
            ...(props.onQueryConfigsChange ? {} : { topNOverride: topN }),
          });
          writePanelTopN(members, topN);
        },
        serverTotalGroups,
        serverTruncatedWithoutTopK,
        warningElement: unitMismatchWarning,
        onInvestigateSeries: showSeriesActions
          ? (
              seriesName: string,
              anchor: { x: number; y: number },
              trigger: HTMLElement | null,
            ): void => {
              openSeriesMenu(seriesName, panelGroupByKeys, anchor, trigger);
            }
          : undefined,
        investigatedSeriesName:
          seriesMenu && isSeriesMenuVisible ? seriesMenu.seriesName : null,
        groupByKeys: panelGroupByKeys,
        isShort,
      });

      /*
       * Compare-to-previous-period ghosts. Built AFTER presentation so
       * they never consume Top-N slots, legend chips, or color positions
       * of live series — for each DISPLAYED series with a same-named
       * previous-window series, append a time-shifted "<name> (previous)"
       * twin. The shift is mandatory: the bucketer indexes points against
       * the CURRENT window's intervals and silently drops anything
       * outside it.
       */
      let renderSeries: Array<SeriesPoint> = displayableSeries;
      let renderColors: Array<ChartColorValue> | undefined = colorsOverride;
      let ghostSeriesNames: Array<string> | undefined = undefined;

      if (
        props.metricResultsPrevious &&
        props.compareOffsetMs &&
        props.compareOffsetMs > 0
      ) {
        const previousSeriesByName: Map<string, SeriesPoint> = new Map<
          string,
          SeriesPoint
        >();
        for (const member of members) {
          const previousResult: AggregatedResult | undefined =
            props.metricResultsPrevious[member.queryConfigIndex];
          if (!previousResult) {
            continue;
          }
          // In its axis's unit, as the member's live series is.
          const reading: OverlayAxisReading = readingOf(member);
          const previousSeries: Array<SeriesPoint> = buildQuerySeries(
            member.queryConfig,
            previousResult,
          );
          for (const series of reading.fit === OverlayUnitFit.Converted
            ? toChartUnitSeries(previousSeries, reading)
            : previousSeries) {
            previousSeriesByName.set(series.seriesName, series);
          }
        }

        const resolveColorForRender: SeriesColorResolver =
          makeResolveColor(displayableSeries);
        const ghosts: Array<SeriesPoint> = [];
        const ghostColors: Array<ChartColorValue> = [];
        const baseColors: Array<ChartColorValue> = displayableSeries.map(
          (series: SeriesPoint, index: number): ChartColorValue => {
            return (
              colorsOverride?.[index] ||
              resolveColorForRender(series.seriesName, index)
            );
          },
        );

        displayableSeries.forEach((series: SeriesPoint, index: number) => {
          const previous: SeriesPoint | undefined = previousSeriesByName.get(
            series.seriesName,
          );
          if (!previous || previous.data.length === 0) {
            return;
          }
          ghosts.push({
            seriesName: `${series.seriesName}${PREVIOUS_PERIOD_SERIES_SUFFIX}`,
            data: previous.data.map((point: { x: Date; y: number }) => {
              return {
                x: new Date(point.x.getTime() + props.compareOffsetMs!),
                y: point.y,
              };
            }),
          });
          // A ghost wears its live twin's color; dash/fade distinguish.
          ghostColors.push(baseColors[index]!);
        });

        if (ghosts.length > 0) {
          renderSeries = [...displayableSeries, ...ghosts];
          renderColors = [...baseColors, ...ghostColors];
          ghostSeriesNames = ghosts.map((ghost: SeriesPoint): string => {
            return ghost.seriesName;
          });
        }
      }

      /*
       * Soft 0–100% range computed from the currently visible series, so
       * hiding the dominant series via the legend rescales the axis to
       * what's actually on screen instead of staying anchored to the
       * peak of a hidden line. Default to the full percent scale so 25%
       * reads like 25% of the axis (not a peak). If a visible series
       * exceeds 100% — e.g. summed-across-cores or mis-tagged data —
       * expand to fit so nothing clips. If the visible data sits well
       * below 100% — e.g. a near-empty 120 GB disk at ~2% — auto-fit
       * to the data so the line is visible instead of hugging the bottom.
       * Negative values pull the floor below 0. The baseline differs by
       * data scale: utilization metrics live in [0, 1], explicit percent
       * units live in [0, 100].
       */
      const isOnSecondAxis: (series: SeriesPoint) => boolean = (
        series: SeriesPoint,
      ): boolean => {
        return getSeriesAxis(series.seriesName) === OverlayAxis.Second;
      };
      // Not on the second axis, nor on a scale of its own.
      const isOnFirstAxis: (series: SeriesPoint) => boolean = (
        series: SeriesPoint,
      ): boolean => {
        return getSeriesAxis(series.seriesName) === OverlayAxis.First;
      };

      if (isPercentChart) {
        const range: { min: number; max: number } = getPercentAxisRange(
          renderSeries.filter(isOnFirstAxis),
          isFractionScale,
        );
        yAxisMin = range.min;
        yAxisMax = range.max;
      }

      if (isSecondAxisPercent) {
        const range: { min: number; max: number } = getPercentAxisRange(
          renderSeries.filter(isOnSecondAxis),
          isSecondAxisFractionScale,
        );
        secondYAxisMin = range.min;
        secondYAxisMax = range.max;
      }

      /*
       * The second axis names every series of its queries, shown or not,
       * so hiding one never moves the plot, and each previous period's
       * line beside its live one.
       */
      const secondYAxis: SecondYAxis | undefined =
        secondAxisLead && secondAxisValueFormatter
          ? {
              legend: isSecondAxisPercent ? "%" : secondAxisUnit,
              options: {
                type: YAxisType.Number,
                formatter: secondAxisValueFormatter,
                precision: YAxisPrecision.NoDecimals,
                max: secondYAxisMax,
                min: secondYAxisMin,
                durationUnitInSeconds:
                  getMemberDurationUnitInSeconds(secondAxisLead),
              },
              seriesNames: [...panelSeries, ...renderSeries]
                .filter(isOnSecondAxis)
                .map((series: SeriesPoint): string => {
                  return series.seriesName;
                })
                .filter((name: string, index: number, names: Array<string>) => {
                  return names.indexOf(name) === index;
                }),
            }
          : undefined;

      /*
       * A scale of its own for each kind of unit neither axis can say
       * (issue #10080), named in its lead's unit, over the domain an axis
       * of it would take: a percent's soft 0-100% range, else its values.
       * Like the second axis, it names every series of its queries, shown or
       * not, and each previous period's line beside its live one.
       */
      const ownScaleYAxes: Array<OwnScaleYAxis> = panelAxes.ownScaleLeads.map(
        (ownScaleLead: PanelMember, ownScale: number): OwnScaleYAxis => {
          const isOnThisScale: (series: SeriesPoint) => boolean = (
            series: SeriesPoint,
          ): boolean => {
            const owner: PanelMember | undefined = getSeriesOwner(
              series.seriesName,
            );

            return Boolean(owner && ownScaleOf(owner) === ownScale);
          };
          const isOwnScaleFraction: boolean =
            ownScaleLead.unit === "1" &&
            ValueFormatter.isFractionMetric(ownScaleLead.metricName);
          const isOwnScalePercent: boolean =
            isOwnScaleFraction ||
            ValueFormatter.isPercentUnit(ownScaleLead.unit);
          const range: { min: number; max: number } | undefined =
            isOwnScalePercent
              ? getPercentAxisRange(
                  renderSeries.filter(isOnThisScale),
                  isOwnScaleFraction,
                )
              : undefined;

          return {
            id: getOwnScaleId(ownScale),
            legend: isOwnScalePercent ? "%" : ownScaleLead.unit,
            options: {
              type: YAxisType.Number,
              formatter:
                ownScaleValueFormatters[ownScale] ||
                getMemberValueFormatter(ownScaleLead, translator.language),
              precision: YAxisPrecision.NoDecimals,
              min: range ? range.min : "auto",
              max: range ? range.max : "auto",
            },
            seriesNames: [...panelSeries, ...renderSeries]
              .filter(isOnThisScale)
              .map((series: SeriesPoint): string => {
                return series.seriesName;
              })
              .filter((name: string, index: number, names: Array<string>) => {
                return names.indexOf(name) === index;
              }),
          };
        },
      );

      /*
       * A series drawn to a scale of its own writes its values as its scale
       * does, in its unit, in the tooltip; every other series, as its axis
       * writes its ticks.
       */
      const seriesValueFormatters: Dictionary<(value: number) => string> = {};
      for (const series of renderSeries) {
        const owner: PanelMember | undefined = getSeriesOwner(
          series.seriesName,
        );

        if (owner && ownScaleOf(owner) !== undefined) {
          const ownScaleFormatter: ValueAxisFormatter =
            getMemberAxisValueFormatter(owner);

          seriesValueFormatters[series.seriesName] = (
            value: number,
          ): string => {
            return ownScaleFormatter(value);
          };
        }
      }

      const chart: Chart = {
        id: chartId,
        type: chartType,
        title:
          firstQuery.metricAliasData?.title ||
          firstQuery.metricAliasData?.legend ||
          queryMetricName ||
          "",
        // A metric's own description in the reader's words (#8572).
        description: getChartDescriptionText(
          firstQuery.metricAliasData,
          translator,
        ),
        metricInfo,
        exemplarPoints: chartExemplars.length > 0 ? chartExemplars : undefined,
        onExemplarClick:
          props.enableExemplarActions === false
            ? undefined
            : handleExemplarClick,
        seriesControls: seriesControls,
        props: {
          data: renderSeries,
          ghostSeriesNames,
          xAxis: {
            legend: "Time",
            options: {
              type: getChartXAxisType(),
              max:
                props.metricViewData.startAndEndDate?.endValue ||
                OneUptimeDate.getCurrentDate(),
              min:
                props.metricViewData.startAndEndDate?.startValue ||
                OneUptimeDate.addRemoveHours(
                  OneUptimeDate.getCurrentDate(),
                  -1,
                ),
              precision: getChartGridPrecision(),
              aggregateType: xAxisAggregationType,
            },
          },
          yAxis: {
            legend: yAxisLegend,
            options: {
              type: YAxisType.Number,
              formatter: firstAxisValueFormatter,
              precision: YAxisPrecision.NoDecimals,
              max: yAxisMax,
              min: yAxisMin,
              durationUnitInSeconds:
                getMemberDurationUnitInSeconds(firstMember),
            },
          },
          secondYAxis: secondYAxis,
          ownScaleYAxes: ownScaleYAxes.length > 0 ? ownScaleYAxes : undefined,
          seriesValueFormatters:
            Object.keys(seriesValueFormatters).length > 0
              ? seriesValueFormatters
              : undefined,
          curve: ChartCurve.MONOTONE,
          sync: true,
          colors: renderColors,
          referenceLines:
            referenceLines.length > 0 ? referenceLines : undefined,
          onTimeRangeSelect: props.onTimeRangeSelect,
          onTimeRangeReset: props.onTimeRangeReset,
          onBucketClick: showSeriesActions
            ? (
                bucketStart: Date,
                bucketEnd: Date,
                valuesAtBucket: Record<string, number | string>,
                formatValueAsDrawn?: (
                  drawnName: string,
                  value: number,
                ) => string,
              ): void => {
                openBucketInspector({
                  title: chart.title,
                  bucketStart,
                  bucketEnd,
                  valuesAtBucket,
                  seriesNames: displayableSeries.map(
                    (series: SeriesPoint): string => {
                      return series.seriesName;
                    },
                  ),
                  formatValue: seriesValueFormatter,
                  formatValueAsDrawn: formatValueAsDrawn,
                });
              }
            : undefined,
          timeReferenceLines: props.timeReferenceLines,
          referenceRegions: props.referenceRegions,
        },
      };

      charts.push(chart);
    }

    /*
     * Render a chart for each formula, after the query charts. Results
     * for formulas live at indices [queryConfigs.length, queryConfigs.length + formulaConfigs.length)
     * in props.metricResults (Metrics.fetchResults appends them in order).
     */
    const formulaConfigs: Array<MetricFormulaConfigData> =
      props.metricViewData.formulaConfigs || [];

    for (
      let formulaIndex: number = 0;
      formulaIndex < formulaConfigs.length;
      formulaIndex++
    ) {
      const formulaConfig: MetricFormulaConfigData =
        formulaConfigs[formulaIndex]!;
      const resultsIndex: number =
        props.metricViewData.queryConfigs.length + formulaIndex;
      const formulaResult: AggregatedResult | undefined =
        props.metricResults[resultsIndex];

      if (!formulaResult) {
        continue;
      }

      const formulaExpression: string =
        formulaConfig.metricFormulaData?.metricFormula || "";

      const formulaChartType: ChartType = getChartTypeForConfig(
        formulaConfig.chartType,
      );

      const formulaUnit: string =
        formulaConfig.metricAliasData?.legendUnit || "";

      const formulaBaseName: string =
        formulaConfig.metricAliasData?.legend ||
        formulaConfig.metricAliasData?.title ||
        formulaExpression ||
        "Formula";

      const formulaChartVariable: string | undefined =
        formulaConfig.metricAliasData?.metricVariable;
      const formulaChartId: string = dedupeChartId(
        formulaChartVariable
          ? `formula-var-${formulaChartVariable}`
          : `formula-${formulaIndex}`,
        usedChartIds,
      );

      /*
       * Multi-series formulas: the evaluator stamps each output row with
       * the group's `attributes` (same shape grouped query rows use), so
       * split rows into one series per group — mirroring the query-chart
       * splitter — and let them flow through the same Top-N/legend
       * machinery. Ungrouped formulas keep their single named series.
       */
      const formulaGroupKeys: Array<string> = (() => {
        const keys: Set<string> = new Set<string>();
        for (const row of formulaResult.data) {
          const attributes: Record<string, unknown> | undefined = (
            row as unknown as Dictionary<unknown>
          )["attributes"] as Record<string, unknown> | undefined;
          if (attributes) {
            for (const key of Object.keys(attributes)) {
              keys.add(key);
            }
          }
        }
        return Array.from(keys).sort();
      })();

      const formulaAllSeries: Array<SeriesPoint> = [];

      if (formulaGroupKeys.length > 0) {
        for (const row of formulaResult.data) {
          const attributes: Record<string, unknown> =
            ((row as unknown as Dictionary<unknown>)["attributes"] as
              | Record<string, unknown>
              | undefined) || {};
          const seriesName: string = formulaGroupKeys
            .map((key: string) => {
              return `${key}=${getSeriesGroupValue(attributes[key])}`;
            })
            .join(", ");

          const existingSeries: SeriesPoint | undefined = formulaAllSeries.find(
            (s: SeriesPoint) => {
              return s.seriesName === seriesName;
            },
          );

          const point: { x: Date; y: number } = {
            x: OneUptimeDate.fromString(row.timestamp),
            y: row.value,
          };

          if (existingSeries) {
            existingSeries.data.push(point);
          } else {
            formulaAllSeries.push({
              seriesName,
              data: [point],
            });
          }
        }
      } else {
        formulaAllSeries.push({
          seriesName: formulaBaseName,
          data: formulaResult.data.map((point: AggregatedModel) => {
            return {
              x: OneUptimeDate.fromString(point.timestamp),
              y: point.value,
            };
          }),
        });
      }

      const formulaReferenceLines: Array<ChartReferenceLineProps> = [
        ...buildThresholdReferenceLines({
          warningThreshold: formulaConfig.warningThreshold,
          criticalThreshold: formulaConfig.criticalThreshold,
          unit: formulaUnit,
          formatterOptions: { language: translator.language },
          extendsDomain: props.thresholdLinesExtendAxis,
        }),
        ...buildMetricChartThresholdLines({
          thresholds: props.thresholds,
          metricVariable: formulaConfig.metricAliasData?.metricVariable,
          unit: formulaUnit,
          formatterOptions: { language: translator.language },
          drawnValues: [
            formulaConfig.warningThreshold,
            formulaConfig.criticalThreshold,
          ],
        }),
      ];

      const formulaMetricInfo: ChartMetricInfo = {
        metricName:
          formulaConfig.metricAliasData?.title ||
          formulaExpression ||
          "Formula",
        aggregationType: "Formula",
        unit: formulaUnit,
      };

      const formulaBasePalette: Array<AvailableChartColorsKeys> =
        getChartPalette(formulaChartType);
      const formulaEffectivePalette: Array<ChartColorValue> =
        formulaConfig.color
          ? [formulaConfig.color, ...formulaBasePalette]
          : formulaBasePalette;

      /*
       * Structurally invalid formula (Metrics.fetchResults attaches the
       * evaluator's message): render the error in the chart slot instead
       * of a silent empty chart. The empty series keeps the chart body
       * rendering exactly like the old failure path.
       */
      const formulaHasError: boolean = Boolean(formulaResult.errorMessage);

      const {
        displayableSeries: formulaDisplayableSeries,
        colorsOverride: formulaColorsOverride,
        seriesControls: formulaSeriesControls,
      }: {
        displayableSeries: Array<SeriesPoint>;
        colorsOverride: Array<ChartColorValue> | undefined;
        seriesControls: ReactElement | undefined;
      } = formulaHasError
        ? {
            displayableSeries: [
              {
                seriesName: formulaBaseName,
                data: [],
              },
            ],
            colorsOverride: undefined,
            seriesControls: (
              <ErrorMessage
                message={
                  <ErrorSentence
                    template="Formula error: {{error}}"
                    error={formulaResult.errorMessage || ""}
                  />
                }
              />
            ),
          }
        : buildSeriesPresentation({
            chartId: formulaChartId,
            allSeries: formulaAllSeries,
            effectiveTopN: DEFAULT_TOP_N_SERIES,
            makeResolveColor: (): SeriesColorResolver => {
              return (seriesName: string, index: number): ChartColorValue => {
                return resolveSeriesColor(seriesName, index, {
                  colorsByGroup: {},
                  effectivePalette: formulaEffectivePalette,
                  groupByKeys: formulaGroupKeys,
                });
              };
            },
            hasColorCustomization: Boolean(formulaConfig.color),
            unitLabel: formulaUnit
              ? getUnitNameInLanguage(formulaUnit, translator, {
                  isTyped: props.areUnitsTyped,
                })
              : "",
            valueFormatter: (value: number): string => {
              return ValueFormatter.formatValue(value, formulaUnit, {
                language: translator.language,
              });
            },
            /*
             * Formula series carry the same key=value group labels as
             * query series (the evaluator stamps group attributes onto
             * output rows), so per-series pivots scope the UNDERLYING
             * queries by those labels — the formula itself has no filter
             * representation.
             */
            onInvestigateSeries: showSeriesActions
              ? (
                  seriesName: string,
                  anchor: { x: number; y: number },
                  trigger: HTMLElement | null,
                ): void => {
                  openSeriesMenu(seriesName, formulaGroupKeys, anchor, trigger);
                }
              : undefined,
            investigatedSeriesName:
              seriesMenu && isSeriesMenuVisible ? seriesMenu.seriesName : null,
            groupByKeys: formulaGroupKeys,
            isShort,
          });

      const formulaChart: Chart = {
        id: formulaChartId,
        type: formulaChartType,
        title:
          formulaConfig.metricAliasData?.title ||
          translator.translateTemplate("Formula: {{formula}}", {
            formula: formulaExpression,
          }),
        description:
          formulaConfig.metricAliasData?.description ||
          translator.translateTemplate("Evaluates: {{formula}}", {
            formula: formulaExpression,
          }),
        metricInfo: formulaMetricInfo,
        seriesControls: formulaSeriesControls,
        props: {
          data: formulaDisplayableSeries,
          xAxis: {
            legend: "Time",
            options: {
              type: getChartXAxisType(),
              max:
                props.metricViewData.startAndEndDate?.endValue ||
                OneUptimeDate.getCurrentDate(),
              min:
                props.metricViewData.startAndEndDate?.startValue ||
                OneUptimeDate.addRemoveHours(
                  OneUptimeDate.getCurrentDate(),
                  -1,
                ),
              precision: getChartGridPrecision(),
              aggregateType: XAxisAggregateType.Average,
            },
          },
          yAxis: {
            legend: formulaUnit,
            options: {
              type: YAxisType.Number,
              // To the figures its step needs, when the chart steps it (#10079).
              formatter: (
                value: number,
                precision?: ValueAxisPrecision,
              ): string => {
                return ValueFormatter.formatValue(value, formulaUnit, {
                  language: translator.language,
                  step: precision?.step,
                  largestTick: precision?.largestTick,
                });
              },
              precision: YAxisPrecision.NoDecimals,
              max: "auto",
              min: "auto",
              // A span of time steps in natural units of time (#10118).
              durationUnitInSeconds:
                ValueFormatter.getDurationUnitInSeconds(formulaUnit),
            },
          },
          curve: ChartCurve.MONOTONE,
          sync: true,
          colors: formulaColorsOverride,
          referenceLines:
            formulaReferenceLines.length > 0
              ? formulaReferenceLines
              : undefined,
          onTimeRangeSelect: props.onTimeRangeSelect,
          onTimeRangeReset: props.onTimeRangeReset,
          onBucketClick: showSeriesActions
            ? (
                bucketStart: Date,
                bucketEnd: Date,
                valuesAtBucket: Record<string, number | string>,
                formatValueAsDrawn?: (
                  drawnName: string,
                  value: number,
                ) => string,
              ): void => {
                openBucketInspector({
                  title: formulaChart.title,
                  bucketStart,
                  bucketEnd,
                  valuesAtBucket,
                  seriesNames: formulaDisplayableSeries.map(
                    (series: SeriesPoint): string => {
                      return series.seriesName;
                    },
                  ),
                  formatValue: (value: number): string => {
                    return ValueFormatter.formatValue(value, formulaUnit, {
                      language: translator.language,
                    });
                  },
                  formatValueAsDrawn: formatValueAsDrawn,
                });
              }
            : undefined,
          timeReferenceLines: props.timeReferenceLines,
          referenceRegions: props.referenceRegions,
        },
      };

      charts.push(formulaChart);
    }

    return charts;
  };

  /*
   * The charts, each line named as its reader reads it: a group with no
   * value in their word, in its line's tooltip row and legend entry. The
   * names the colors, the hidden series and the pins go by are kept: a
   * chart's colors are handed over by position, and a moment's values come
   * back keyed by the names drawn (openBucketInspector reads them so).
   */
  const getChartsForReader: () => Array<Chart> = (): Array<Chart> => {
    return getCharts().map((chart: Chart): Chart => {
      const data: Array<SeriesPoint> = withSeriesNamesForReader(
        chart.props.data,
        translator,
      );

      if (data === chart.props.data) {
        return chart;
      }

      const ghostSeriesNames: Array<string> | undefined = (
        chart.props as { ghostSeriesNames?: Array<string> | undefined }
      ).ghostSeriesNames;
      const secondYAxis: SecondYAxis | undefined = (
        chart.props as { secondYAxis?: SecondYAxis | undefined }
      ).secondYAxis;
      const ownScaleYAxes: Array<OwnScaleYAxis> | undefined = (
        chart.props as { ownScaleYAxes?: Array<OwnScaleYAxis> | undefined }
      ).ownScaleYAxes;
      const seriesValueFormatters:
        | Dictionary<(value: number) => string>
        | undefined = (
        chart.props as {
          seriesValueFormatters?:
            | Dictionary<(value: number) => string>
            | undefined;
        }
      ).seriesValueFormatters;
      const forReader: (name: string) => string = (name: string): string => {
        return getSeriesNameForReader(name, translator);
      };

      return {
        ...chart,
        props: {
          ...chart.props,
          data: data,
          ...(ghostSeriesNames
            ? {
                ghostSeriesNames: ghostSeriesNames.map(forReader),
              }
            : {}),
          ...(secondYAxis
            ? {
                secondYAxis: {
                  ...secondYAxis,
                  seriesNames: secondYAxis.seriesNames.map(forReader),
                },
              }
            : {}),
          ...(ownScaleYAxes
            ? {
                ownScaleYAxes: ownScaleYAxes.map(
                  (ownScaleYAxis: OwnScaleYAxis): OwnScaleYAxis => {
                    return {
                      ...ownScaleYAxis,
                      seriesNames: ownScaleYAxis.seriesNames.map(forReader),
                    };
                  },
                ),
              }
            : {}),
          ...(seriesValueFormatters
            ? {
                seriesValueFormatters: Object.fromEntries(
                  Object.entries(seriesValueFormatters).map(
                    ([name, formatter]: [string, (value: number) => string]): [
                      string,
                      (value: number) => string,
                    ] => {
                      return [forReader(name), formatter];
                    },
                  ),
                ),
              }
            : {}),
        },
      };
    });
  };

  /*
   * Derived only while the series menu is open: the series-scoped view
   * (drives which items render), the "host.name = prod-01" narrowing
   * summary, and the resource pages this series can jump to.
   */
  const seriesMenuScoped: SeriesScopedViewData | null =
    seriesMenu && isSeriesMenuVisible
      ? getScopedViewDataForSeries(seriesMenu)
      : null;
  const seriesMenuNarrowSummary: string = seriesMenuScoped
    ? MetricSeriesScope.getAppliedSeriesLabelSummary({
        queryConfigs: props.metricViewData.queryConfigs,
        seriesLabels: seriesMenuScoped.seriesLabels,
        // An empty group, in the reader's word: "service.name = (nicht gesetzt)".
        unsetLabel: getUnsetText(translator),
      })
    : "";
  // The series the menu is for, as its chip names it.
  const seriesMenuReaderName: string = seriesMenu
    ? getSeriesNameForReader(seriesMenu.seriesName, translator)
    : "";
  const seriesMenuResourceTargets: Array<SeriesResourceTarget> =
    seriesMenuScoped
      ? getSeriesResourceTargets({
          seriesLabels: seriesMenuScoped.seriesLabels,
          queryConfigs: props.metricViewData.queryConfigs,
        })
      : [];

  const resourceTargetIconByKind: Record<
    SeriesResourceTarget["kind"],
    IconProp
  > = {
    host: IconProp.ServerStack,
    service: IconProp.Cube,
    kubernetesCluster: IconProp.SquareStack3D,
    networkDevice: IconProp.Signal,
  };

  return (
    <>
      <ChartGroup
        charts={getChartsForReader()}
        hideCard={props.hideCard}
        chartCssClass={props.chartCssClass}
        syncId={props.chartSyncId}
        minPlotHeight={props.minPlotHeight}
        isCompact={props.isCompact}
        hostHeightInPx={props.widgetHeightInPx}
        hostWidthInPx={props.widgetWidthInPx}
        isTitledByHost={props.isTitledByWidget}
      />
      {/*
       * Both pivot menus render through a body portal: dashboard widget
       * containers are overflow-hidden and (via the canvas) can sit in a
       * transformed ancestor, which turns position:fixed into
       * position-relative-to-that-ancestor — a menu anchored at viewport
       * coordinates would land clipped or off-target. document.body has
       * neither problem.
       */}
      {exemplarMenu && isExemplarMenuVisible
        ? ReactDOM.createPortal(
            <div
              ref={exemplarMenuRef}
              role="menu"
              aria-orientation="vertical"
              aria-label={translator.translateText("Exemplar actions")}
              className="fixed z-50 w-48 rounded-lg bg-white py-1 shadow-xl ring-1 ring-gray-200 focus:outline-none"
              style={{
                left: `${exemplarMenu.position.x}px`,
                top: `${exemplarMenu.position.y}px`,
              }}
              onKeyDown={handleExemplarMenuKeyDown}
            >
              <MoreMenuItem
                key="exemplar-view-trace"
                icon={IconProp.Layers}
                text="View trace"
                onClick={() => {
                  closeExemplarMenu();
                  navigateToExemplarTrace(exemplarMenu.exemplar);
                }}
              />
              <MoreMenuItem
                key="exemplar-view-logs"
                icon={IconProp.Logs}
                text="View logs"
                onClick={() => {
                  closeExemplarMenu();
                  navigateToExemplarLogs(exemplarMenu.exemplar);
                }}
              />
            </div>,
            document.body,
          )
        : null}
      {seriesMenu && isSeriesMenuVisible
        ? ReactDOM.createPortal(
            <div
              ref={seriesMenuRef}
              role="menu"
              aria-orientation="vertical"
              aria-label={translator.translateText(
                "Series investigation actions",
              )}
              className="fixed z-50 w-64 rounded-lg bg-white py-1 shadow-xl ring-1 ring-gray-200 focus:outline-none"
              style={{
                left: `${seriesMenu.position.x}px`,
                top: `${seriesMenu.position.y}px`,
              }}
              onKeyDown={handleSeriesMenuKeyDown}
            >
              <div className="mx-1 mb-1 border-b border-gray-100 px-3 pb-2 pt-1.5">
                <p
                  className="truncate text-xs font-medium text-gray-900"
                  title={seriesMenuReaderName}
                >
                  {seriesMenuReaderName}
                </p>
                {seriesMenuNarrowSummary ? (
                  <p
                    className="mt-0.5 truncate text-xs text-gray-500"
                    title={seriesMenuNarrowSummary}
                  >
                    {translator.translateTemplate("Scoped to {{scope}}", {
                      scope: seriesMenuNarrowSummary,
                    })}
                  </p>
                ) : seriesMenu.groupByKeys.length > 0 ? (
                  /*
                   * A grouped chart whose series name did not parse back into
                   * labels (e.g. overlay panels rename colliding series) —
                   * being explicit beats implying a narrowing that never
                   * happened.
                   */
                  <p className="mt-0.5 truncate text-xs text-gray-500">
                    {translator.translateText(
                      "Couldn't scope to this series — actions cover the whole chart",
                    )}
                  </p>
                ) : null}
              </div>
              {exemplarWindow ? (
                <MoreMenuItem
                  key="series-investigate-window"
                  icon={IconProp.MagnifyingGlassPlus}
                  text="Investigate in panel"
                  onClick={() => {
                    const menuState: SeriesMenuState = seriesMenu;
                    closeSeriesMenu();
                    setInvestigation({
                      title: getSeriesNameForReader(
                        menuState.seriesName,
                        translator,
                      ),
                      window: exemplarWindow,
                      viewData:
                        getScopedViewDataForSeries(menuState).scopedViewData,
                    });
                  }}
                />
              ) : null}
              {props.onQueryConfigsChange && seriesMenuScoped?.didNarrow ? (
                <MoreMenuItem
                  key="series-filter"
                  icon={IconProp.Filter}
                  text="Filter to this series"
                  onClick={() => {
                    const menuState: SeriesMenuState = seriesMenu;
                    closeSeriesMenu();
                    applySeriesFilter(menuState);
                  }}
                />
              ) : null}
              {!props.onQueryConfigsChange ? (
                <MoreMenuItem
                  key="series-explorer"
                  icon={IconProp.ExternalLink}
                  text="Open in Metric Explorer"
                  onClick={() => {
                    const menuState: SeriesMenuState = seriesMenu;
                    closeSeriesMenu();
                    openSeriesInExplorer(menuState);
                  }}
                />
              ) : null}
              <MoreMenuItem
                key="series-view-logs"
                icon={IconProp.Logs}
                text="View logs"
                onClick={() => {
                  const menuState: SeriesMenuState = seriesMenu;
                  closeSeriesMenu();
                  navigateSeriesToSignal(menuState, "logs").catch(() => {
                    // Best-effort navigation; failures already degrade inside.
                  });
                }}
              />
              <MoreMenuItem
                key="series-view-traces"
                icon={IconProp.Layers}
                text="View traces"
                onClick={() => {
                  const menuState: SeriesMenuState = seriesMenu;
                  closeSeriesMenu();
                  navigateSeriesToSignal(menuState, "traces").catch(() => {
                    // Best-effort navigation; failures already degrade inside.
                  });
                }}
              />
              <MoreMenuItem
                key="series-view-exceptions"
                icon={IconProp.Bug}
                text="View exceptions"
                onClick={() => {
                  const menuState: SeriesMenuState = seriesMenu;
                  closeSeriesMenu();
                  navigateSeriesToExceptions(menuState).catch(() => {
                    // Best-effort navigation; failures already degrade inside.
                  });
                }}
              />
              {seriesMenuResourceTargets.map((target: SeriesResourceTarget) => {
                return (
                  <MoreMenuItem
                    key={`series-resource-${target.kind}`}
                    icon={resourceTargetIconByKind[target.kind]}
                    text={target.label}
                    onClick={() => {
                      closeSeriesMenu();
                      openSeriesResource(target).catch(() => {
                        // Resolution failures leave the user where they are.
                      });
                    }}
                  />
                );
              })}
            </div>,
            document.body,
          )
        : null}
      {bucketInspector && isBucketInspectorVisible
        ? ReactDOM.createPortal(
            /*
             * The chrome (title, row numbers, notes, buttons) is not
             * selectable; the values are (select-text), so the window, a
             * series name or a number can still be copied.
             */
            <div
              ref={bucketInspectorRef}
              role="dialog"
              aria-label={translator.translateTemplate("Values at {{time}}", {
                time: OneUptimeDate.getDateAsFormattedString(
                  bucketInspector.bucketStart,
                ),
              })}
              className="fixed z-50 w-[300px] select-none rounded-lg bg-white shadow-xl ring-1 ring-gray-200 focus:outline-none"
              style={{
                left: `${bucketInspector.position.x}px`,
                top: `${bucketInspector.position.y}px`,
              }}
              onKeyDown={(event: React.KeyboardEvent<HTMLDivElement>) => {
                if (event.key === "Escape") {
                  event.preventDefault();
                  closeBucketInspector();
                }
              }}
              onMouseDown={(event: React.MouseEvent<HTMLDivElement>) => {
                if (event.detail <= 1) {
                  bucketInspectorPressedRef.current = true;
                  return;
                }
                if (!bucketInspectorPressedRef.current) {
                  // The chart's double-click: select no word of this card.
                  event.preventDefault();
                  /*
                   * A double-click slower than the chart's wait for one
                   * (DOUBLE_CLICK_DISAMBIGUATION_MS, well inside the
                   * platforms' own double-click time) opened this card
                   * under the pointer with its first click, and its second
                   * press landed here instead of on the chart. While the
                   * chart offers a reset, that press is still the way back
                   * out of the zoom (issue #4116): the card goes, and the
                   * zoom is reset.
                   */
                  if (
                    isSecondPressOfDoubleClick(event) &&
                    chartsTimeRangeReset
                  ) {
                    closeBucketInspector();
                    chartsTimeRangeReset();
                  }
                }
              }}
              onClickCapture={(event: React.MouseEvent<HTMLDivElement>) => {
                if (event.detail > 1 && !bucketInspectorPressedRef.current) {
                  // Nor press the button it happens to land on.
                  event.preventDefault();
                  event.stopPropagation();
                }
              }}
            >
              <div className="border-b border-gray-100 px-3 py-2">
                <p
                  className="truncate text-xs font-semibold text-gray-900"
                  title={bucketInspector.title}
                >
                  {bucketInspector.title}
                </p>
                <p className="mt-0.5 select-text text-xs tabular-nums text-gray-500">
                  {OneUptimeDate.getInBetweenDatesAsFormattedString(
                    new InBetween<Date>(
                      bucketInspector.bucketStart,
                      bucketInspector.bucketEnd,
                    ),
                  )}
                </p>
              </div>
              <div className="max-h-52 space-y-0.5 overflow-y-auto px-3 py-2">
                {bucketInspector.entries.length === 0 ? (
                  <p className="text-xs text-gray-500">
                    {translator.translateText("No data points in this bucket.")}
                  </p>
                ) : (
                  bucketInspector.entries.map(
                    (entry: BucketInspectorEntry, index: number) => {
                      return (
                        <div
                          key={entry.name}
                          className="flex items-baseline justify-between gap-3"
                        >
                          <span className="min-w-0 flex-1 select-text truncate text-xs text-gray-700">
                            <span className="mr-1.5 select-none tabular-nums text-gray-500">
                              {index + 1}.
                            </span>
                            {entry.name}
                          </span>
                          <span className="shrink-0 select-text text-xs font-medium tabular-nums text-gray-900">
                            {bucketInspector.formatValue(
                              entry.value,
                              entry.seriesName,
                            )}
                          </span>
                        </div>
                      );
                    },
                  )
                )}
                {bucketInspector.hiddenCount > 0 ? (
                  <p className="pt-1 text-xs text-gray-500">
                    {translator.translatePlural(
                      MORE_SERIES_TEMPLATE,
                      bucketInspector.hiddenCount,
                    )}
                  </p>
                ) : null}
              </div>
              <div className="flex items-center justify-end gap-2 border-t border-gray-100 px-3 py-2">
                <button
                  type="button"
                  className="rounded-md px-2 py-1 text-xs font-medium text-gray-600 hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                  onClick={closeBucketInspector}
                >
                  {translator.translateText("Close")}
                </button>
                <Button
                  title="Investigate this moment"
                  icon={IconProp.MagnifyingGlassPlus}
                  buttonStyle={ButtonStyleType.PRIMARY}
                  buttonSize={ButtonSize.Small}
                  onClick={investigateBucket}
                />
              </div>
            </div>,
            document.body,
          )
        : null}
      {investigation ? (
        <InvestigationDrawer
          title={investigation.title}
          window={investigation.window}
          metricViewData={investigation.viewData}
          onClose={() => {
            setInvestigation(null);
          }}
        />
      ) : null}
    </>
  );
};

export default MetricCharts;
