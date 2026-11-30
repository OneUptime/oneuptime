import React, { FunctionComponent, ReactElement, useRef } from "react";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import LiveLogsToggle from "./LiveLogsToggle";
import LogTimeRangePicker from "./LogTimeRangePicker";
import ColumnSelector from "./ColumnSelector";
import SavedViewsDropdown from "./SavedViewsDropdown";
import KeyboardShortcutsHelp from "./KeyboardShortcutsHelp";
import Icon from "../../Icon/Icon";
import IconProp from "../../../../Types/Icon/IconProp";
import MoreMenu from "../../MoreMenu/MoreMenu";
import MoreMenuItem from "../../MoreMenu/MoreMenuItem";
import Tooltip from "../../Tooltip/Tooltip";
import {
  LiveLogsOptions,
  LogsSavedViewOption,
  LogsSignalPivotAction,
  LogsTableColumnOption,
  LogsViewMode,
} from "../types";
import RangeStartAndEndDateTime from "../../../../Types/Time/RangeStartAndEndDateTime";
import { ResultTotal } from "../../../Utils/Telemetry/ResultTotal";
import TelemetryResultTotal from "../../TelemetryViewer/components/TelemetryResultTotal";
import useComponentOutsideClick from "../../../Types/UseComponentOutsideClick";
import LayeredPopover from "../../Tooltip/LayeredPopover";

export interface LogsViewerToolbarProps {
  resultCount: number;
  // `resultCount` is only how many logs are known so far: "100+ results".
  isResultCountLowerBound?: boolean | undefined;
  /*
   * The size of the result set when the list cannot say (see
   * UseResultTotal): shown instead of `resultCount` — "1,234,567 logs",
   * "Counting logs…", "50+ logs". Without it `resultCount` is the total.
   */
  resultTotal?: ResultTotal | undefined;
  // Logs shown up to the end of this page: all an uncounted total vouches for.
  rowsThroughPage?: number | undefined;
  /*
   * No count and no page while the list could not load: the list area says
   * why, and a count of the rows before it would describe another search.
   */
  hideResultCount?: boolean | undefined;
  currentPage?: number;
  // Undefined while the total is not known, and then the page has no "of N".
  totalPages?: number | undefined;
  className?: string;
  liveOptions?: LiveLogsOptions;
  timeRange?: RangeStartAndEndDateTime;
  onTimeRangeChange?: (value: RangeStartAndEndDateTime) => void;
  // Whether the picker offers "Reset zoom"; see LogTimeRangePicker.
  showResetZoom?: boolean | undefined;
  onCreateSavedView?: (() => void) | undefined;
  savedViews?: Array<LogsSavedViewOption> | undefined;
  // Every saved view the host has, and its search of them (#10646).
  savedViewCount?: number | undefined;
  onSavedViewSearch?: ((text: string) => void) | undefined;
  selectedSavedViewId?: string | null | undefined;
  onSavedViewSelect?: ((viewId: string) => void) | undefined;
  onClearSavedView?: (() => void) | undefined;
  onEditSavedView?: ((viewId: string) => void) | undefined;
  onDeleteSavedView?: ((viewId: string) => void) | undefined;
  onUpdateCurrentSavedView?: (() => void) | undefined;
  availableColumns?: Array<LogsTableColumnOption> | undefined;
  selectedColumns?: Array<string> | undefined;
  onSelectedColumnsChange?: ((columns: Array<string>) => void) | undefined;
  viewMode?: LogsViewMode | undefined;
  onViewModeChange?: ((mode: LogsViewMode) => void) | undefined;
  onExportCSV?: (() => void) | undefined;
  onExportJSON?: (() => void) | undefined;
  showKeyboardShortcuts?: boolean | undefined;
  onToggleKeyboardShortcuts?: (() => void) | undefined;
  onShowDocumentation?: (() => void) | undefined;
  // "Create monitor": a monitor watching what the view shows.
  onCreateMonitor?: (() => void) | undefined;
  // "Add to dashboard": pins a LogChart widget for the active filters.
  onAddToDashboard?: (() => void) | undefined;
  // "Declare incident": opens Declare Incident with this view's scope.
  onDeclareIncident?: (() => void) | undefined;
  signalPivotActions?: Array<LogsSignalPivotAction> | undefined;
  /*
   * The phone-only "Filters" toggle for the facet sidebar. Below md the
   * sidebar stacks above the list, folded until this opens it; from md up it
   * always shows beside the list and the toggle is hidden. `facetPanelId` is
   * the sidebar's id, for aria-controls.
   */
  facetPanelId?: string | undefined;
  isFacetPanelOpen?: boolean | undefined;
  onToggleFacetPanel?: (() => void) | undefined;
}

export const LOGS_VIEWER_TOOLBAR_TEST_ID: string = "logs-viewer-toolbar";
export const LOGS_VIEWER_FILTERS_TOGGLE_TEST_ID: string =
  "logs-viewer-filters-toggle";
export const LOGS_VIEWER_EXPORT_MENU_TEST_ID: string =
  "logs-viewer-export-menu";
export const LOGS_VIEWER_DISPLAY_CONTROLS_TEST_ID: string =
  "logs-viewer-display-controls";

/*
 * The toolbar's row: the view's controls (List and Analytics, the related
 * signals, saved views, the count) and the display controls (columns,
 * Create monitor, export, the time range, Live). They share the row while
 * it has room for both; past that the display controls take a row of their
 * own, whole - at 1280px beside a service's side menu, at 1024 and 768 -
 * where each group used to break into ragged lines of its own. So no button
 * gives up its words for room (#9455): Create monitor was a bare bell from
 * md up until the toolbar was 77rem wide.
 */
export const LOGS_VIEWER_TOOLBAR_CLASS_NAME: string =
  "relative flex flex-wrap items-center justify-between gap-3";

/*
 * The display controls: at the end of whichever row they are on from md up,
 * and start-aligned below md, on a row of their own under the view's
 * controls. No wider than the toolbar (min-w-0 max-w-full), so the time
 * range picker in it cuts a long custom range short instead of running past
 * the card.
 */
export const LOGS_VIEWER_DISPLAY_CONTROLS_CLASS_NAME: string =
  "flex min-w-0 max-w-full flex-wrap items-center justify-start gap-2 md:ms-auto md:justify-end";

const LogsViewerToolbar: FunctionComponent<LogsViewerToolbarProps> = (
  props: LogsViewerToolbarProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { currentPage, totalPages } = props;
  const hasPaginationSummary: boolean = Boolean(
    currentPage &&
      ((totalPages && totalPages > 0) ||
        props.resultTotal ||
        props.isResultCountLowerBound),
  );
  const hasPageCount: boolean = Boolean(totalPages && totalPages > 0);

  const {
    ref: exportDropdownRef,
    isComponentVisible: isExportOpen,
    setIsComponentVisible: setIsExportOpen,
  } = useComponentOutsideClick(false);

  // What the Export menu and the keyboard shortcuts open from.
  const exportButtonRef: React.MutableRefObject<HTMLButtonElement | null> =
    useRef<HTMLButtonElement | null>(null);
  const shortcutsButtonRef: React.MutableRefObject<HTMLButtonElement | null> =
    useRef<HTMLButtonElement | null>(null);

  const showExport: boolean = Boolean(props.onExportCSV || props.onExportJSON);

  return (
    /*
     * Below md the two groups wrap onto their own rows instead of sharing
     * one: side by side they squeezed each other on a phone. Every popover
     * of the row - Columns, Export, the shortcuts, the time range, saved
     * views - is drawn over the page from its trigger (LayeredPopover), not
     * inside the row: under a list with no filter bar the row is inside the
     * list's card, which cut off whatever ran past its foot (#9859). It
     * stays inside the window's sides on a phone.
     */
    <div
      className={`${LOGS_VIEWER_TOOLBAR_CLASS_NAME} ${props.className || ""}`}
      data-testid={LOGS_VIEWER_TOOLBAR_TEST_ID}
    >
      {/* Left group: View management + stats */}
      <div className="flex flex-wrap items-center gap-3">
        {props.facetPanelId && props.onToggleFacetPanel && (
          <button
            type="button"
            className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1.5 text-xs font-medium shadow-sm transition-colors md:hidden ${
              props.isFacetPanelOpen
                ? "border-indigo-300 bg-indigo-50 text-indigo-700"
                : "border-gray-200 bg-white text-gray-700 hover:border-gray-300 hover:bg-gray-50"
            }`}
            aria-expanded={Boolean(props.isFacetPanelOpen)}
            aria-controls={props.facetPanelId}
            data-testid={LOGS_VIEWER_FILTERS_TOGGLE_TEST_ID}
            onClick={props.onToggleFacetPanel}
          >
            <Icon icon={IconProp.Filter} className="h-3.5 w-3.5" />
            <span>{translator.translateText("Filters")}</span>
          </button>
        )}

        {props.viewMode && props.onViewModeChange && (
          <div className="inline-flex rounded-md shadow-sm" role="group">
            <button
              type="button"
              className={`inline-flex items-center gap-1.5 rounded-l-md border px-3 py-1.5 text-xs font-medium transition-colors ${
                props.viewMode === "list"
                  ? "border-indigo-500 bg-indigo-50 text-indigo-700"
                  : "border-gray-300 bg-white text-gray-700 hover:bg-gray-50"
              }`}
              onClick={() => {
                props.onViewModeChange!("list");
              }}
            >
              <svg
                className="h-3.5 w-3.5"
                fill="none"
                viewBox="0 0 24 24"
                strokeWidth={1.5}
                stroke="currentColor"
              >
                <path
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  d="M3.75 12h16.5m-16.5 3.75h16.5M3.75 19.5h16.5M5.625 4.5h12.75a1.875 1.875 0 0 1 0 3.75H5.625a1.875 1.875 0 0 1 0-3.75Z"
                />
              </svg>
              {translator.translateText("List")}
            </button>
            <button
              type="button"
              className={`inline-flex items-center gap-1.5 rounded-r-md border px-3 py-1.5 text-xs font-medium transition-colors ${
                props.viewMode === "analytics"
                  ? "border-indigo-500 bg-indigo-50 text-indigo-700"
                  : "border-gray-300 bg-white text-gray-700 hover:bg-gray-50"
              }`}
              onClick={() => {
                props.onViewModeChange!("analytics");
              }}
            >
              <svg
                className="h-3.5 w-3.5"
                fill="none"
                viewBox="0 0 24 24"
                strokeWidth={1.5}
                stroke="currentColor"
              >
                <path
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  d="M3 13.125C3 12.504 3.504 12 4.125 12h2.25c.621 0 1.125.504 1.125 1.125v6.75C7.5 20.496 6.996 21 6.375 21h-2.25A1.125 1.125 0 0 1 3 19.875v-6.75ZM9.75 8.625c0-.621.504-1.125 1.125-1.125h2.25c.621 0 1.125.504 1.125 1.125v11.25c0 .621-.504 1.125-1.125 1.125h-2.25a1.125 1.125 0 0 1-1.125-1.125V8.625ZM16.5 4.125c0-.621.504-1.125 1.125-1.125h2.25C20.496 3 21 3.504 21 4.125v15.75c0 .621-.504 1.125-1.125 1.125h-2.25a1.125 1.125 0 0 1-1.125-1.125V4.125Z"
                />
              </svg>
              {translator.translateText("Analytics")}
            </button>
          </div>
        )}

        {props.signalPivotActions && props.signalPivotActions.length > 0 && (
          <div
            className="inline-flex items-center gap-0.5 rounded-md border border-gray-200 bg-white p-0.5 shadow-sm"
            aria-label={translator.translateText("Related telemetry signals")}
          >
            {props.signalPivotActions.map((action: LogsSignalPivotAction) => {
              return (
                <Tooltip key={action.id} text={action.tooltip}>
                  <button
                    type="button"
                    aria-label={translator.translateText(action.tooltip)}
                    className="inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium text-gray-600 transition-colors hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                    onClick={action.onClick}
                  >
                    {action.icon && (
                      <Icon icon={action.icon} className="h-3.5 w-3.5" />
                    )}
                    <span>{translator.translateText(action.label)}</span>
                  </button>
                </Tooltip>
              );
            })}
          </div>
        )}

        {props.savedViews && props.onSavedViewSelect && (
          <SavedViewsDropdown
            savedViews={props.savedViews}
            selectedSavedViewId={props.selectedSavedViewId}
            onSelect={props.onSavedViewSelect}
            onClear={props.onClearSavedView}
            onCreate={props.onCreateSavedView}
            onEdit={props.onEditSavedView}
            onDelete={props.onDeleteSavedView}
            onUpdateCurrent={props.onUpdateCurrentSavedView}
            totalCount={props.savedViewCount}
            onSearchTextChange={props.onSavedViewSearch}
          />
        )}

        {!props.hideResultCount && (
          <div className="flex items-center gap-2 text-xs text-gray-500">
            {props.resultTotal ? (
              <TelemetryResultTotal
                total={props.resultTotal}
                rowsThroughPage={props.rowsThroughPage ?? props.resultCount}
                itemLabel="logs"
              />
            ) : (
              <span className="font-medium text-gray-700">
                {props.isResultCountLowerBound
                  ? translator.translatePlural(
                      {
                        one: "{{count}}+ results",
                        other: "{{count}}+ results",
                      },
                      props.resultCount,
                    )
                  : translator.translatePlural(
                      { one: "{{count}} result", other: "{{count}} results" },
                      props.resultCount,
                    )}
              </span>
            )}
            {hasPaginationSummary && (
              <span className="whitespace-nowrap text-gray-500">
                {hasPageCount
                  ? translator.translateTemplate(
                      "Page {{current}} of {{total}}",
                      {
                        current: translator.formatNumber(currentPage || 0),
                        total: translator.formatNumber(totalPages || 0),
                      },
                    )
                  : translator.translateTemplate("Page {{current}}", {
                      current: translator.formatNumber(currentPage || 0),
                    })}
              </span>
            )}
          </div>
        )}
      </div>

      {/* Right group: Display controls. */}
      <div
        className={LOGS_VIEWER_DISPLAY_CONTROLS_CLASS_NAME}
        data-testid={LOGS_VIEWER_DISPLAY_CONTROLS_TEST_ID}
      >
        {props.availableColumns &&
          props.selectedColumns &&
          props.onSelectedColumnsChange && (
            <ColumnSelector
              availableColumns={props.availableColumns}
              selectedColumns={props.selectedColumns}
              onChange={props.onSelectedColumnsChange}
            />
          )}

        {props.onCreateMonitor && (
          <Tooltip text="Create monitor: get alerted about logs like these.">
            {/*
             * Its words show at every width: a bell alone, named only by
             * this tooltip, was found by hovering (#9455). Where the row has
             * no room for them, the display controls take a row of their
             * own (LOGS_VIEWER_TOOLBAR_CLASS_NAME).
             */}
            <button
              type="button"
              className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50"
              onClick={props.onCreateMonitor}
              data-testid="logs-create-monitor"
            >
              <Icon icon={IconProp.Bell} className="h-3.5 w-3.5" />
              <span data-testid="logs-create-monitor-label">
                {translator.translateText("Create monitor")}
              </span>
            </button>
          </Tooltip>
        )}

        {(props.onAddToDashboard || props.onDeclareIncident) && (
          <MoreMenu
            ariaLabel="More actions"
            dataTestId="logs-more-actions"
            elementToBeShownInsteadOfButton={
              <Icon
                icon={IconProp.EllipsisHorizontal}
                className="h-3.5 w-3.5"
              />
            }
            triggerClassName="inline-flex items-center justify-center rounded-md border border-gray-200 bg-white px-2 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50"
          >
            {props.onAddToDashboard ? (
              <MoreMenuItem
                text="Add to dashboard"
                icon={IconProp.ChartPie}
                tooltip="Add this telemetry view as a widget on a dashboard."
                dataTestId="logs-add-to-dashboard"
                onClick={props.onAddToDashboard}
              />
            ) : (
              <></>
            )}
            {props.onDeclareIncident ? (
              <MoreMenuItem
                text="Declare incident"
                icon={IconProp.Alert}
                tooltip="Declare an incident with this view's context pre-filled."
                dataTestId="logs-declare-incident"
                onClick={props.onDeclareIncident}
              />
            ) : (
              <></>
            )}
          </MoreMenu>
        )}

        {props.onShowDocumentation && (
          <button
            type="button"
            className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50"
            onClick={props.onShowDocumentation}
            title={translator.translateText("Setup Documentation")}
          >
            <svg
              className="h-3.5 w-3.5"
              fill="none"
              viewBox="0 0 24 24"
              strokeWidth={1.5}
              stroke="currentColor"
            >
              <path
                strokeLinecap="round"
                strokeLinejoin="round"
                d="M12 6.042A8.967 8.967 0 0 0 6 3.75c-1.052 0-2.062.18-3 .512v14.25A8.987 8.987 0 0 1 6 18c2.305 0 4.408.867 6 2.292m0-14.25a8.966 8.966 0 0 1 6-2.292c1.052 0 2.062.18 3 .512v14.25A8.987 8.987 0 0 0 18 18a8.967 8.967 0 0 0-6 2.292m0-14.25v14.25"
              />
            </svg>
            {translator.translateText("Docs")}
          </button>
        )}

        {props.onToggleKeyboardShortcuts && (
          <div>
            <button
              ref={shortcutsButtonRef}
              type="button"
              className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1.5 text-xs font-medium shadow-sm transition-colors ${
                props.showKeyboardShortcuts
                  ? "border-indigo-300 bg-indigo-50 text-indigo-700"
                  : "border-gray-200 bg-white text-gray-700 hover:border-gray-300 hover:bg-gray-50"
              }`}
              onClick={props.onToggleKeyboardShortcuts}
              title={translator.translateText("Keyboard shortcuts (?)")}
              aria-expanded={Boolean(props.showKeyboardShortcuts)}
            >
              <kbd className="inline-flex h-4 min-w-[1rem] items-center justify-center rounded border border-current px-0.5 font-mono text-xs font-semibold leading-none">
                ?
              </kbd>
            </button>
            {props.showKeyboardShortcuts && (
              <KeyboardShortcutsHelp
                anchorRef={shortcutsButtonRef}
                onClose={props.onToggleKeyboardShortcuts}
              />
            )}
          </div>
        )}

        {showExport && (
          <div ref={exportDropdownRef}>
            <button
              ref={exportButtonRef}
              type="button"
              className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50"
              aria-expanded={isExportOpen}
              onClick={() => {
                setIsExportOpen(!isExportOpen);
              }}
            >
              <svg
                className="h-3.5 w-3.5"
                fill="none"
                viewBox="0 0 24 24"
                strokeWidth={1.5}
                stroke="currentColor"
              >
                <path
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  d="M3 16.5v2.25A2.25 2.25 0 0 0 5.25 21h13.5A2.25 2.25 0 0 0 21 18.75V16.5M16.5 12 12 16.5m0 0L7.5 12m4.5 4.5V3"
                />
              </svg>
              {translator.translateText("Export")}
              <svg
                className="h-3 w-3"
                fill="none"
                viewBox="0 0 24 24"
                strokeWidth={2}
                stroke="currentColor"
              >
                <path
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  d="m19.5 8.25-7.5 7.5-7.5-7.5"
                />
              </svg>
            </button>
            {isExportOpen && (
              <LayeredPopover
                anchorRef={exportButtonRef}
                ownerRef={exportDropdownRef}
                align="end"
                onClose={() => {
                  setIsExportOpen(false);
                }}
              >
                <div
                  className="w-40 max-w-[calc(100vw-1rem)] rounded-md border border-gray-200 bg-white py-1 shadow-lg"
                  data-testid={LOGS_VIEWER_EXPORT_MENU_TEST_ID}
                >
                  {props.onExportCSV && (
                    <button
                      type="button"
                      className="flex w-full items-center gap-2 px-3 py-1.5 text-start text-xs text-gray-700 hover:bg-gray-50"
                      onClick={() => {
                        setIsExportOpen(false);
                        props.onExportCSV!();
                      }}
                    >
                      {translator.translateText("Export as CSV")}
                    </button>
                  )}
                  {props.onExportJSON && (
                    <button
                      type="button"
                      className="flex w-full items-center gap-2 px-3 py-1.5 text-start text-xs text-gray-700 hover:bg-gray-50"
                      onClick={() => {
                        setIsExportOpen(false);
                        props.onExportJSON!();
                      }}
                    >
                      {translator.translateText("Export as JSON")}
                    </button>
                  )}
                </div>
              </LayeredPopover>
            )}
          </div>
        )}

        {props.timeRange && props.onTimeRangeChange && (
          <LogTimeRangePicker
            value={props.timeRange}
            onChange={props.onTimeRangeChange}
            showResetZoom={props.showResetZoom}
          />
        )}

        {props.liveOptions && <LiveLogsToggle {...props.liveOptions} />}
      </div>
    </div>
  );
};

export default LogsViewerToolbar;
