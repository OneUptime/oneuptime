import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import DashboardMode from "Common/Types/Dashboard/DashboardMode";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import RangeStartAndEndDateTime from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRangePickerDropdown from "Common/UI/Components/Date/TimeRangePickerDropdown";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import { formatCompactDuration } from "Common/Utils/Milliseconds";
import DashboardViewConfig, {
  AutoRefreshInterval,
  getAutoRefreshIntervalInMs,
} from "Common/Types/Dashboard/DashboardViewConfig";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Loader from "Common/UI/Components/Loader/Loader";
import DashboardVariableSelector from "./DashboardVariableSelector";
import DashboardVariablesModal from "./DashboardVariablesModal";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import AddWidgetModal from "./AddWidgetModal";
import DashboardDefaultsBar from "./DashboardDefaultsBar";
import useToolbarChoiceMenuKeys from "./UseToolbarChoiceMenuKeys";
import useMenuKeptOnScreen from "./UseMenuKeptOnScreen";
import {
  AUTO_REFRESH_DEFAULT_CHOICE_TEST_ID,
  getAutoRefreshDefaultChoiceValue,
} from "./DashboardDefaultsCopy";
import DashboardStackingLayers from "Common/UI/Utils/DashboardStackingLayers";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, composedValue } from "Common/UI/Utils/TranslateTemplate";
import TimeRange from "Common/Types/Time/TimeRange";
import { DASHBOARD_TIME_RANGE_FALLBACK } from "Common/Types/Dashboard/DashboardTimeRange";
import {
  DASHBOARD_AUTO_REFRESH_FALLBACK,
  formatAutoRefreshInterval,
} from "Common/Types/Dashboard/DashboardAutoRefresh";
import {
  DashboardRowHeight,
  getDashboardRowHeight,
} from "Common/Types/Dashboard/DashboardRowHeight";
import { getDefaultChoiceLabel } from "Common/UI/Utils/DefaultChoiceLabel";
import { getDashboardHistoryShortcutLabels } from "../Utils/DashboardHistoryShortcuts";

/*
 * The dashboard's name and its description, each on one line: as wide as
 * its words, up to its line, and cut short at its own end - an English name
 * on a Persian page keeps its start in view. The line it sits on puts it on
 * the page's side, beside the icon.
 */
export const DASHBOARD_TOOLBAR_TEXT_CLASS_NAME: string =
  "inline-block max-w-full truncate align-top";

/*
 * The toolbar's main row; the box at its end that holds the controls and
 * the ⋯ menu; and the controls.
 */
export const DASHBOARD_TOOLBAR_ROW_TEST_ID: string = "dashboard-toolbar-row";
export const DASHBOARD_TOOLBAR_END_TEST_ID: string = "dashboard-toolbar-end";
export const DASHBOARD_TOOLBAR_CONTROLS_TEST_ID: string =
  "dashboard-toolbar-controls";

// Beside the name while editing: Editing, or Unsaved changes once the board differs.
export const DASHBOARD_TOOLBAR_EDIT_STATE_TEST_ID: string =
  "dashboard-toolbar-edit-state";

/*
 * The row's last box (issue #10409): Full Screen - or, full screen, Fill the
 * Screen and Exit Full Screen - then the ⋯ menu.
 */
export const DASHBOARD_TOOLBAR_SCREEN_TEST_ID: string =
  "dashboard-toolbar-screen";
export const DASHBOARD_FULL_SCREEN_BUTTON_TEST_ID: string =
  "dashboard-full-screen";
export const DASHBOARD_EDIT_BUTTON_TEST_ID: string = "dashboard-edit-button";
export const DASHBOARD_EXIT_FULL_SCREEN_BUTTON_TEST_ID: string =
  "dashboard-exit-full-screen";
export const DASHBOARD_FILL_SCREEN_BUTTON_TEST_ID: string =
  "dashboard-fill-screen";
export const DASHBOARD_REFRESH_NOW_BUTTON_TEST_ID: string =
  "dashboard-refresh-now-button";

/*
 * The square buttons at the row's end - Full Screen, Fill the Screen and
 * the ⋯ menu's - one look: an icon in a quiet box, its name in its tooltip
 * and read out.
 */
export const DASHBOARD_TOOLBAR_SQUARE_BUTTON_CLASS_NAME: string =
  "flex items-center justify-center rounded-lg w-8 h-8 bg-gray-50 border border-gray-200/60 hover:bg-gray-100 transition-colors cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400";

/*
 * The block that holds the icon and the name: a container, so the line in
 * it lays itself out by the block's width, not the window's.
 */
export const DASHBOARD_TOOLBAR_NAME_BLOCK_CLASS_NAME: string =
  "flex min-w-0 flex-1 basis-0 items-center gap-3 sm:basis-60 [container-type:inline-size]";

/*
 * The name and the editing chip. Where the block is narrower than 26rem - a
 * phone, or the controls beside it - the chip goes under the name, in both
 * of its states: beside it, the long state ("Nicht gespeicherte
 * Änderungen") left a German phone's name at "O.", and a chip that moved
 * under the name only once the board differed would push the board down
 * at the first change. From 26rem it sits beside the name.
 */
export const DASHBOARD_TOOLBAR_NAME_LINE_CLASS_NAME: string =
  "flex items-center gap-2 [@container(max-width:26rem)]:flex-col [@container(max-width:26rem)]:items-start [@container(max-width:26rem)]:gap-1";

// The heading that holds the name: all of the line's width when the chip is under it.
export const DASHBOARD_TOOLBAR_NAME_HEADING_CLASS_NAME: string =
  "min-w-0 text-sm font-semibold text-gray-800 [@container(max-width:26rem)]:max-w-full";

export interface ComponentProps {
  onEditClick: () => void;
  onSaveClick: () => void;
  onCancelEditClick: () => void;
  /*
   * Full Screen (issue #10409): the dashboard alone, over the whole window,
   * its toolbar and board still working. A square button at the row's end,
   * in view and edit mode alike, and an item of the ⋯ menu.
   */
  onFullScreenClick: () => void;
  /*
   * Whether the dashboard is shown full screen. The row's end then holds
   * Exit Full Screen (Escape does the same), and Fill the Screen where the
   * browser could fill the screen and does not yet (canFillScreen).
   */
  isFullScreen?: boolean | undefined;
  onExitFullScreenClick?: (() => void) | undefined;
  canFillScreen?: boolean | undefined;
  onFillScreenClick?: (() => void) | undefined;
  /*
   * ⋯ -> Open in New Tab: this dashboard, full screen, in a tab of its own.
   * Left out, the menu has no Open in New Tab.
   */
  onOpenInNewTabClick?: (() => void) | undefined;
  dashboardMode: DashboardMode;
  /*
   * Whether the board being edited differs from the one editing started
   * from. Cancel asks before it throws changes away ("Discard unsaved
   * changes?"); with none, it goes back to view mode at once - "You have
   * unsaved changes" would not be true. Left out, Cancel always asks.
   */
  hasUnsavedChanges?: boolean | undefined;
  onAddComponentClick: (type: DashboardComponentType) => void;
  isSaving: boolean;
  dashboardName: string;
  dashboardDescription?: string | undefined;
  startAndEndDate: RangeStartAndEndDateTime;
  onStartAndEndDateChange: (startAndEndDate: RangeStartAndEndDateTime) => void;
  /*
   * A drag-selection on a time-series widget has narrowed the whole board.
   * The picker then reads "Custom", which says nothing about there being a
   * way back — so the toolbar spells one out next to it, alongside the
   * double-click gesture on the panels themselves.
   */
  isTimeRangeZoomed?: boolean | undefined;
  onResetTimeRangeZoom?: (() => void) | undefined;
  dashboardViewConfig: DashboardViewConfig;
  autoRefreshInterval: AutoRefreshInterval;
  onAutoRefreshIntervalChange: (interval: AutoRefreshInterval) => void;
  onRefreshClick?: (() => void) | undefined;
  isRefreshing?: boolean | undefined;
  variables?: Array<DashboardVariable> | undefined;
  onVariableValueChange?:
    | ((
        variableId: string,
        change: {
          selectedValue?: string | undefined;
          selectedValues?: Array<string> | undefined;
        },
      ) => void)
    | undefined;
  onVariablesDefinitionChange?:
    | ((variables: Array<DashboardVariable>) => void)
    | undefined;
  telemetryAttributeOptions?: Array<string> | undefined;
  /*
   * Whether the signed-in user may write to this dashboard. False hides or
   * locks every affordance that leads to a save - the toolbar is the only
   * way into edit mode, so this is where a reader is turned back.
   */
  canEditDashboard: boolean;
  /*
   * Why editing is locked, ready for the tooltip on the disabled menu item.
   * Undefined means there is nothing honest to say yet (the permission
   * snapshot has not landed), and the item is hidden instead of accusing the
   * user of missing a permission they may well hold - same contract as
   * PermissionGate.
   */
  editDashboardDisabledReason?: string | undefined;
  /*
   * Opens the dashboard's Sharing page, where who can view it is one choice
   * and the public link can be copied. Shown to everyone who can open the
   * dashboard: someone who may not change who can view it still sees who
   * can, and copies the link. Left out, the menu has no Share.
   */
  onShareClick?: (() => void) | undefined;
  /*
   * Whether the Add Widget dialog is open, when the page opens it too: an
   * empty board has an Add Widget of its own (Canvas/BlankCanvas), which
   * puts the board in edit mode with this dialog open. Left out, the
   * toolbar keeps the dialog to itself.
   */
  isAddWidgetModalOpen?: boolean | undefined;
  onAddWidgetModalOpenChange?: ((isOpen: boolean) => void) | undefined;
  /*
   * The dashboard's own defaults, which each viewer's time range picker and
   * auto-refresh menu offer first as "Default (...)", the way back from a
   * pick of their own (issue #5080). isOnDefault... says the viewer is on
   * the default, so that choice is the one ticked. Left out, neither picker
   * offers it.
   */
  defaultTimeRange?: TimeRange | undefined;
  isOnDefaultTimeRange?: boolean | undefined;
  onDefaultTimeRangeSelect?: (() => void) | undefined;
  defaultAutoRefreshInterval?: AutoRefreshInterval | undefined;
  isOnDefaultAutoRefresh?: boolean | undefined;
  onDefaultAutoRefreshSelect?: (() => void) | undefined;
  /*
   * While editing: the dashboard's defaults as the editor sets them, in a
   * row under the toolbar's buttons (DashboardDefaultsBar), read from and
   * written to the config being edited, so Save Changes saves them and
   * Discard Changes throws them away. Left out, there is no such row.
   */
  onDashboardDefaultsChange?:
    | ((defaults: {
        timeRange?: TimeRange | undefined;
        refreshInterval?: AutoRefreshInterval | undefined;
        rowHeight?: DashboardRowHeight | undefined;
      }) => void)
    | undefined;
  canUndo?: boolean | undefined;
  canRedo?: boolean | undefined;
  onUndoClick?: (() => void) | undefined;
  onRedoClick?: (() => void) | undefined;
  onVersionHistoryClick?: (() => void) | undefined;
  versionCount?: number | undefined;
}

export interface CountdownCircleProps {
  durationMs: number;
  size: number;
  strokeWidth: number;
  label: string;
  isRefreshing: boolean;
}

/*
 * Compact countdown wording beside the auto-refresh ring, in the reader's
 * language and digits. Durations above a minute stay in minutes ("14m",
 * "5m") so 5m/15m timers never overflow into 3-digit seconds; the final
 * minute counts down in seconds ("60s" -> "1s").
 */
export function formatCountdownRemaining(
  remainingSec: number,
  translator: Translator,
): string {
  const clampedSeconds: number = Math.max(0, Math.ceil(remainingSec));

  if (clampedSeconds > 60) {
    return formatCompactDuration(translator, {
      minutes: Math.floor(clampedSeconds / 60),
    });
  }

  return formatCompactDuration(translator, {
    seconds: clampedSeconds,
  });
}

export const CountdownCircle: FunctionComponent<CountdownCircleProps> = (
  props: CountdownCircleProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const totalSeconds: number = Math.max(1, Math.ceil(props.durationMs / 1000));
  const [remainingSec, setRemainingSec] = useState<number>(totalSeconds);

  useEffect(() => {
    setRemainingSec(totalSeconds);
  }, [totalSeconds]);

  // Reset countdown when a manual or scheduled refresh triggers.
  useEffect(() => {
    if (props.isRefreshing) {
      setRemainingSec(totalSeconds);
    }
  }, [props.isRefreshing, totalSeconds]);

  /*
   * Visibility-aware 1-second tick: pauses while the tab is hidden so the
   * indicator stays synced with DashboardView's auto-refresh hook and never
   * burns 60fps React re-renders.
   */
  useVisibilityAwareInterval(
    () => {
      setRemainingSec((previous: number): number => {
        return previous <= 1 ? totalSeconds : previous - 1;
      });
    },
    1000,
    {
      jitterRatio: 0,
      enabled: !props.isRefreshing,
    },
  );

  const progress: number = Math.min(
    1,
    Math.max(0, (totalSeconds - remainingSec) / totalSeconds),
  );
  const radius: number = (props.size - props.strokeWidth) / 2;
  const circumference: number = 2 * Math.PI * radius;
  const strokeDashoffset: number = circumference * (1 - progress);
  const center: number = props.size / 2;

  return (
    <div className="flex items-center gap-1.5">
      <div
        className="relative shrink-0"
        style={{ width: props.size, height: props.size }}
        aria-hidden="true"
      >
        <svg
          width={props.size}
          height={props.size}
          className="transform -rotate-90"
        >
          {/* Background circle */}
          <circle
            cx={center}
            cy={center}
            r={radius}
            fill="none"
            stroke="var(--ou-chart-track, #e5e7eb)"
            strokeWidth={props.strokeWidth}
          />
          {/* Progress circle */}
          <circle
            cx={center}
            cy={center}
            r={radius}
            fill="none"
            stroke="#6366f1"
            strokeWidth={props.strokeWidth}
            strokeDasharray={circumference}
            strokeDashoffset={strokeDashoffset}
            strokeLinecap="round"
            className="transition-[stroke-dashoffset] duration-1000 ease-linear"
          />
        </svg>
      </div>
      <span
        className="text-xs font-semibold text-indigo-600 tabular-nums"
        data-testid="dashboard-auto-refresh-countdown"
      >
        {formatCountdownRemaining(remainingSec, translator)}
      </span>
      <span className="text-xs text-gray-500 font-medium">{props.label}</span>
    </div>
  );
};

interface AutoRefreshDropdownProps {
  autoRefreshInterval: AutoRefreshInterval;
  autoRefreshMs: number | null;
  isAutoRefreshActive: boolean;
  isRefreshing: boolean;
  onAutoRefreshIntervalChange: (interval: AutoRefreshInterval) => void;
  // "Default (1m)", first: the dashboard's own, and the way back to it.
  defaultInterval?: AutoRefreshInterval | undefined;
  isOnDefault?: boolean | undefined;
  onDefaultSelect?: (() => void) | undefined;
}

const AutoRefreshDropdown: FunctionComponent<AutoRefreshDropdownProps> = (
  props: AutoRefreshDropdownProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isOpen, setIsOpen] = useState<boolean>(false);
  const menuId: string = useId();
  const dropdownRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const buttonRef: React.RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);
  const menuRef: React.RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);

  const hasDefaultChoice: boolean = Boolean(
    props.defaultInterval && props.onDefaultSelect,
  );

  const close: () => void = useCallback((): void => {
    setIsOpen(false);
  }, []);

  // Arrows, Home, End, Escape and Tab, as the product's other menus take them.
  useToolbarChoiceMenuKeys({ isOpen, menuRef, buttonRef, close });

  // On the screen, wherever a phone's toolbar wraps the button to.
  useMenuKeptOnScreen({ isOpen, menuRef });

  // A choice made: the menu closes, and the focus goes back to its button.
  const choose: (pick: () => void) => void = (pick: () => void): void => {
    pick();
    setIsOpen(false);
    buttonRef.current?.focus();
  };

  // Close on outside click
  useEffect(() => {
    const handleClickOutside: (event: MouseEvent) => void = (
      event: MouseEvent,
    ): void => {
      if (
        dropdownRef.current &&
        !dropdownRef.current.contains(event.target as Node)
      ) {
        setIsOpen(false);
      }
    };

    document.addEventListener("mousedown", handleClickOutside);
    return () => {
      document.removeEventListener("mousedown", handleClickOutside);
    };
  }, []);

  return (
    <div className="relative inline-block" ref={dropdownRef}>
      {/* Trigger: countdown circle when active, refresh icon when not */}
      <button
        ref={buttonRef}
        type="button"
        className={`flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 transition-colors cursor-pointer border focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400 ${
          props.isAutoRefreshActive
            ? "bg-indigo-50/50 border-indigo-100 hover:bg-indigo-50"
            : "bg-gray-50 border-gray-200/60 hover:bg-gray-100"
        }`}
        onClick={() => {
          setIsOpen(!isOpen);
        }}
        title={translator.translateText("Auto-refresh settings")}
        aria-haspopup="menu"
        aria-expanded={isOpen}
        aria-controls={isOpen ? menuId : undefined}
      >
        {props.isAutoRefreshActive && props.autoRefreshMs ? (
          <CountdownCircle
            durationMs={props.autoRefreshMs}
            size={18}
            strokeWidth={2}
            label={
              formatAutoRefreshInterval(
                props.autoRefreshInterval,
                translator.language,
              ) || ""
            }
            isRefreshing={props.isRefreshing}
          />
        ) : (
          <>
            <Icon
              icon={IconProp.Refresh}
              className="w-3.5 h-3.5 text-gray-500"
            />
            <span className="text-xs text-gray-500">
              {translator.translateText("Auto-refresh: Off")}
            </span>
          </>
        )}
      </button>

      {/*
       * Dropdown: as wide as its longest choice, so none wraps in a long
       * language, and hung from the button's end - its right, its left in
       * a right-to-left language - so it opens over the board, not past
       * the toolbar's edge; moved back onto the screen when a phone's
       * toolbar wraps the button to the other side (useMenuKeptOnScreen).
       */}
      {isOpen && (
        <div
          ref={menuRef}
          id={menuId}
          role="menu"
          aria-label={translator.translateText("Auto-refresh settings")}
          className="absolute end-0 mt-2 w-max min-w-[14rem] rounded-lg bg-white shadow-xl ring-1 ring-gray-200 focus:outline-none py-1"
          /*
           * Issue #3660: this used to be `z-10`, which lost to a clicked
           * widget's raise and left the picker opening behind the board. The
           * canvas can no longer compete for the page's layers at all, and
           * this puts the menu on the same layer as every other toolbar menu.
           */
          style={{ zIndex: DashboardStackingLayers.toolbarPopup }}
        >
          {hasDefaultChoice && props.defaultInterval ? (
            <div className="mb-1 border-b border-gray-100 pb-1" role="none">
              <button
                type="button"
                role="menuitemradio"
                aria-checked={Boolean(props.isOnDefault)}
                tabIndex={-1}
                data-testid={AUTO_REFRESH_DEFAULT_CHOICE_TEST_ID}
                className={`w-full text-start whitespace-nowrap px-4 py-2 text-sm flex items-center gap-2 hover:bg-gray-50 focus:outline-none focus-visible:bg-gray-100 ${
                  props.isOnDefault
                    ? "text-indigo-600 font-medium"
                    : "text-gray-700"
                }`}
                onClick={() => {
                  choose(() => {
                    props.onDefaultSelect?.();
                  });
                }}
              >
                <span className="w-4 shrink-0 text-center" aria-hidden="true">
                  {props.isOnDefault ? "\u2713" : ""}
                </span>
                {getDefaultChoiceLabel({
                  translator,
                  value: getAutoRefreshDefaultChoiceValue(
                    props.defaultInterval,
                  ),
                })}
              </button>
            </div>
          ) : (
            <></>
          )}
          {Object.values(AutoRefreshInterval).map(
            (interval: AutoRefreshInterval) => {
              /*
               * While the viewer is on the default, its own choice above is
               * the one ticked, not the interval it names.
               */
              const isSelected: boolean =
                interval === props.autoRefreshInterval &&
                !(hasDefaultChoice && props.isOnDefault);
              return (
                <button
                  type="button"
                  role="menuitemradio"
                  aria-checked={isSelected}
                  tabIndex={-1}
                  key={interval}
                  className={`w-full text-start whitespace-nowrap px-4 py-2 text-sm flex items-center gap-2 hover:bg-gray-50 focus:outline-none focus-visible:bg-gray-100 ${
                    isSelected ? "text-indigo-600 font-medium" : "text-gray-700"
                  }`}
                  onClick={() => {
                    choose(() => {
                      props.onAutoRefreshIntervalChange(interval);
                    });
                  }}
                >
                  <span className="w-4 shrink-0 text-center" aria-hidden="true">
                    {isSelected ? "\u2713" : ""}
                  </span>
                  {interval === AutoRefreshInterval.OFF
                    ? translator.translateText("Auto-refresh Off")
                    : translator.translateTemplate(
                        "Refresh every {{interval}}",
                        {
                          interval: composedValue(
                            (sentence: Translator): string => {
                              return (
                                formatAutoRefreshInterval(
                                  interval,
                                  sentence.language,
                                ) || ""
                              );
                            },
                          ),
                        },
                      )}
                </button>
              );
            },
          )}
        </div>
      )}
    </div>
  );
};

const DashboardToolbar: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isEditMode: boolean = props.dashboardMode === DashboardMode.Edit;

  const [showCancelModal, setShowCancelModal] = useState<boolean>(false);
  const [ownShowAddWidgetModal, setOwnShowAddWidgetModal] =
    useState<boolean>(false);
  const [showVariablesModal, setShowVariablesModal] = useState<boolean>(false);

  // The page's say when it has one (isAddWidgetModalOpen), else the toolbar's.
  const showAddWidgetModal: boolean =
    props.isAddWidgetModalOpen !== undefined
      ? props.isAddWidgetModalOpen
      : ownShowAddWidgetModal;

  const setShowAddWidgetModal: (isOpen: boolean) => void = (
    isOpen: boolean,
  ): void => {
    setOwnShowAddWidgetModal(isOpen);
    props.onAddWidgetModalOpenChange?.(isOpen);
  };

  const isSaving: boolean = props.isSaving;

  const hasComponents: boolean = Boolean(
    props.dashboardViewConfig &&
      props.dashboardViewConfig.components &&
      props.dashboardViewConfig.components.length > 0,
  );

  const isAutoRefreshActive: boolean =
    props.autoRefreshInterval !== AutoRefreshInterval.OFF;

  // The defaults in the config being edited, as the editing row shows them.
  const editedDefaultTimeRange: TimeRange =
    props.dashboardViewConfig.timeRange || DASHBOARD_TIME_RANGE_FALLBACK;
  const editedDefaultAutoRefreshInterval: AutoRefreshInterval =
    props.dashboardViewConfig.refreshInterval ||
    DASHBOARD_AUTO_REFRESH_FALLBACK;
  const autoRefreshMs: number | null = getAutoRefreshIntervalInMs(
    props.autoRefreshInterval,
  );
  const historyShortcuts: {
    undo: string;
    redo: string;
    save: string;
    duplicate: string;
    saveAriaKeyShortcut: string;
  } = getDashboardHistoryShortcutLabels();

  const undoTitle: string = props.canUndo
    ? translator.translateTemplate("Undo ({{shortcut}})", {
        shortcut: historyShortcuts.undo,
      })
    : translator.translateText("Nothing to undo") || "Nothing to undo";
  const redoTitle: string = props.canRedo
    ? translator.translateTemplate("Redo ({{shortcut}})", {
        shortcut: historyShortcuts.redo,
      })
    : translator.translateText("Nothing to redo") || "Nothing to redo";

  /*
   * What the controls hold: the time range, the auto-refresh and the
   * variables while viewing a dashboard with widgets, the editing actions
   * while editing, or the saving notice. An empty dashboard being viewed
   * has none of them, only the ⋯ menu.
   */
  const hasControls: boolean =
    (hasComponents && !isEditMode) ||
    (!isSaving && isEditMode && props.canEditDashboard) ||
    isSaving;

  /*
   * Inset from the board's sides beside the side menu; below md, where the
   * page's own menu is a card above the dashboard, the toolbar and the
   * board line up with it.
   */
  return (
    <div className="md:mx-3 mt-3 mb-3">
      <div
        className="rounded-2xl bg-white border border-gray-200/60"
        style={{
          boxShadow:
            "var(--ou-card-shadow, 0 2px 8px -2px rgba(0, 0, 0, 0.08), 0 1px 4px -1px rgba(0, 0, 0, 0.04))",
        }}
      >
        {/*
         * Main toolbar row: the dashboard's name, then its controls and its
         * ⋯ menu together. They sit beside the name while the name keeps
         * room to be read (15rem), and move under it, at the end of the
         * row, where they do not fit - the ⋯ menu always last. On a phone
         * the name and the ⋯ menu share the first line and the controls
         * have a line of their own, from its start: there the controls and
         * the ⋯ menu's box is display: contents, so each is a part of the
         * row. The row used to be one line that never wrapped, on a page at
         * least 1000px wide, so on a phone the controls sat past the right
         * edge of the screen.
         */}
        <div
          className="flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-2.5"
          data-testid={DASHBOARD_TOOLBAR_ROW_TEST_ID}
        >
          {/* Left: Icon + Title + Description */}
          <div className={DASHBOARD_TOOLBAR_NAME_BLOCK_CLASS_NAME}>
            <div className="flex-shrink-0 w-8 h-8 rounded-lg bg-indigo-50 flex items-center justify-center">
              <Icon
                icon={IconProp.Layout}
                className="w-4 h-4 text-indigo-500"
              />
            </div>
            {/*
             * The dashboard's name and description are words someone wrote,
             * in their language whatever the page's: each reads its own way
             * (IsolatedText), so an English one on a Persian page is cut
             * short at its own end and keeps its start in view, and each
             * lines up with the page, beside the icon. The name is the
             * page's second heading: the page's own title above the toolbar
             * is its first.
             */}
            <div className="min-w-0">
              <div className={DASHBOARD_TOOLBAR_NAME_LINE_CLASS_NAME}>
                <h2 className={DASHBOARD_TOOLBAR_NAME_HEADING_CLASS_NAME}>
                  <IsolatedText
                    text={props.dashboardName}
                    title={props.dashboardName}
                    className={DASHBOARD_TOOLBAR_TEXT_CLASS_NAME}
                  />
                </h2>
                {/*
                 * While editing, what the board holds, quietly, where an
                 * editor's title says it (issue #7403): Editing while the
                 * board is as editing found it, Unsaved changes - amber,
                 * steady - once it differs (hasUnsavedChanges), and Editing
                 * again should the change be undone. It used to say Editing
                 * from Edit Dashboard to Save Changes, changed or not, so an
                 * editor learnt there was something to save only by trying
                 * to leave. One chip whose words change, kept whole (the
                 * name gives way first, or the chip goes under it where the
                 * name's block is narrow), so no button moves. A screen
                 * reader hears it once as the board first differs (a
                 * status: polite), not at every change after.
                 */}
                {isEditMode && (
                  <span
                    role="status"
                    className="flex shrink-0"
                    data-testid={DASHBOARD_TOOLBAR_EDIT_STATE_TEST_ID}
                    data-has-unsaved-changes={
                      props.hasUnsavedChanges ? "true" : "false"
                    }
                  >
                    {props.hasUnsavedChanges ? (
                      <Pill text="Unsaved changes" tone={PillTone.Warning} />
                    ) : (
                      <Pill
                        text="Editing"
                        tone={PillTone.Info}
                        isPulsing={true}
                      />
                    )}
                  </span>
                )}
              </div>
              {props.dashboardDescription && !isEditMode && (
                <p className="text-xs text-gray-500 mt-0.5 max-w-md">
                  <IsolatedText
                    text={props.dashboardDescription}
                    title={props.dashboardDescription}
                    className={DASHBOARD_TOOLBAR_TEXT_CLASS_NAME}
                  />
                </p>
              )}
            </div>
          </div>

          {/* Right: the controls, then the ⋯ menu */}
          <div
            className="max-sm:contents sm:ms-auto sm:flex sm:flex-wrap sm:items-center sm:justify-end sm:gap-1.5"
            data-testid={DASHBOARD_TOOLBAR_END_TEST_ID}
          >
            {/* Time range + Auto-refresh + Variables + Actions */}
            {hasControls ? (
              <div
                className="flex flex-wrap items-center gap-1.5 max-sm:order-last max-sm:w-full sm:justify-end"
                data-testid={DASHBOARD_TOOLBAR_CONTROLS_TEST_ID}
              >
                {/* Time range + variables (live in both view and edit modes) */}
                {hasComponents && !isSaving && (
                  <>
                    {/* Template variables */}
                    {props.variables &&
                      props.variables.length > 0 &&
                      props.onVariableValueChange && (
                        <>
                          <DashboardVariableSelector
                            variables={props.variables}
                            onVariableValueChange={props.onVariableValueChange}
                          />
                          {/*
                           * Between the variables and the time range on one
                           * line; on a phone they wrap, and a rule would hang
                           * at the end of a line.
                           */}
                          <div className="w-px h-5 bg-gray-200 mx-0.5 max-sm:hidden"></div>
                        </>
                      )}

                    <TimeRangePickerDropdown
                      value={props.startAndEndDate}
                      onChange={(startAndEndDate: RangeStartAndEndDateTime) => {
                        props.onStartAndEndDateChange(startAndEndDate);
                      }}
                      dataTestIdPrefix="dashboard-time-range"
                      dropdownWidthInPx={320}
                      defaultRange={props.defaultTimeRange}
                      isOnDefaultRange={props.isOnDefaultTimeRange}
                      onDefaultRangeSelect={props.onDefaultTimeRangeSelect}
                      showStepButtons={true}
                    />

                    {props.isTimeRangeZoomed && props.onResetTimeRangeZoom && (
                      <button
                        type="button"
                        className="inline-flex items-center gap-1 rounded-md px-1.5 py-1 text-xs font-medium text-indigo-600 transition-colors hover:bg-indigo-50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                        title={translator.translateText(
                          "Reset the dashboard to the time range it had before the zoom",
                        )}
                        aria-label={translator.translateText("Reset zoom")}
                        onClick={() => {
                          props.onResetTimeRangeZoom?.();
                        }}
                      >
                        <Icon
                          icon={IconProp.MagnifyingGlassMinus}
                          className="h-3.5 w-3.5"
                        />
                        {translator.translateText("Reset zoom")}
                      </button>
                    )}

                    {/* Manual refresh, auto-refresh, and direct Edit action (view mode only) */}
                    {!isEditMode && (
                      <>
                        {props.onRefreshClick && (
                          <Tooltip text="Refresh now">
                            <button
                              type="button"
                              onClick={props.onRefreshClick}
                              disabled={Boolean(props.isRefreshing)}
                              aria-label={translator.translateText(
                                "Refresh now",
                              )}
                              data-testid={DASHBOARD_REFRESH_NOW_BUTTON_TEST_ID}
                              className={`inline-flex items-center justify-center rounded-lg w-8 h-8 bg-gray-50 border border-gray-200/60 text-gray-600 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400 ${getHandDrawnButtonStateClassName(
                                {
                                  isLocked: false,
                                  isBusy: Boolean(props.isRefreshing),
                                  hoverClassName:
                                    "hover:bg-gray-100 hover:text-gray-900",
                                },
                              )}`}
                            >
                              <Icon
                                icon={IconProp.Refresh}
                                className={`w-3.5 h-3.5 ${
                                  props.isRefreshing
                                    ? "animate-spin text-indigo-600"
                                    : ""
                                }`}
                              />
                            </button>
                          </Tooltip>
                        )}

                        {/* Auto-refresh section */}
                        <AutoRefreshDropdown
                          autoRefreshInterval={props.autoRefreshInterval}
                          autoRefreshMs={autoRefreshMs}
                          isAutoRefreshActive={isAutoRefreshActive}
                          isRefreshing={props.isRefreshing || false}
                          onAutoRefreshIntervalChange={
                            props.onAutoRefreshIntervalChange
                          }
                          defaultInterval={props.defaultAutoRefreshInterval}
                          isOnDefault={props.isOnDefaultAutoRefresh}
                          onDefaultSelect={props.onDefaultAutoRefreshSelect}
                        />

                        {/* Direct Edit action in view mode for editors (Edit Dashboard also stays in ⋯) */}
                        {props.canEditDashboard && (
                          <Button
                            title="Edit"
                            icon={IconProp.Pencil}
                            buttonStyle={ButtonStyleType.OUTLINE}
                            buttonSize={ButtonSize.Small}
                            onClick={props.onEditClick}
                            dataTestId={DASHBOARD_EDIT_BUTTON_TEST_ID}
                          />
                        )}
                      </>
                    )}
                  </>
                )}

                {/* Edit mode actions */}
                {!isSaving && isEditMode && props.canEditDashboard && (
                  <div className="flex flex-wrap items-center gap-2 sm:justify-end">
                    {/* Undo / Redo group */}
                    {props.onUndoClick && props.onRedoClick && (
                      <div
                        role="group"
                        aria-label={translator.translateText("Undo and redo")}
                        className="flex items-center gap-0.5 rounded-lg bg-gray-50 border border-gray-200/60 p-0.5"
                        data-testid="dashboard-undo-redo"
                      >
                        <button
                          type="button"
                          disabled={!props.canUndo}
                          aria-label={undoTitle}
                          title={undoTitle}
                          data-testid="dashboard-undo-button"
                          className={`inline-flex items-center justify-center w-7 h-7 rounded-md transition-all focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400 ${getHandDrawnButtonStateClassName(
                            {
                              isLocked: !props.canUndo,
                              hoverClassName:
                                "text-gray-700 hover:bg-white hover:text-gray-900 hover:shadow-sm",
                            },
                          )}`}
                          onClick={() => {
                            if (props.canUndo) {
                              props.onUndoClick?.();
                            }
                          }}
                        >
                          <Icon
                            icon={IconProp.ArrowUturnLeft}
                            className="w-3.5 h-3.5"
                          />
                        </button>
                        <button
                          type="button"
                          disabled={!props.canRedo}
                          aria-label={redoTitle}
                          title={redoTitle}
                          data-testid="dashboard-redo-button"
                          className={`inline-flex items-center justify-center w-7 h-7 rounded-md transition-all focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400 ${getHandDrawnButtonStateClassName(
                            {
                              isLocked: !props.canRedo,
                              hoverClassName:
                                "text-gray-700 hover:bg-white hover:text-gray-900 hover:shadow-sm",
                            },
                          )}`}
                          onClick={() => {
                            if (props.canRedo) {
                              props.onRedoClick?.();
                            }
                          }}
                        >
                          <Icon
                            icon={IconProp.ArrowUturnRight}
                            className="w-3.5 h-3.5"
                          />
                        </button>
                      </div>
                    )}

                    {/* Construction tools — segmented pill */}
                    <div className="flex items-center gap-0.5 rounded-lg bg-gray-50 border border-gray-200/60 p-0.5">
                      <button
                        type="button"
                        className="inline-flex items-center gap-1.5 h-7 px-2.5 rounded-md text-xs font-medium text-gray-700 hover:bg-white hover:text-gray-900 hover:shadow-sm transition-all cursor-pointer"
                        onClick={() => {
                          setShowAddWidgetModal(true);
                        }}
                        title={translator.translateText("Add Widget")}
                      >
                        <Icon icon={IconProp.Add} className="w-3.5 h-3.5" />
                        <span>{translator.translateText("Add Widget")}</span>
                      </button>

                      {props.onVariablesDefinitionChange && (
                        <button
                          type="button"
                          className="inline-flex items-center gap-1.5 h-7 px-2.5 rounded-md text-xs font-medium text-gray-700 hover:bg-white hover:text-gray-900 hover:shadow-sm transition-all cursor-pointer"
                          onClick={() => {
                            setShowVariablesModal(true);
                          }}
                          title={translator.translateText("Variables")}
                        >
                          <Icon
                            icon={IconProp.Variable}
                            className="w-3.5 h-3.5"
                          />
                          <span>{translator.translateText("Variables")}</span>
                          {props.variables && props.variables.length > 0 && (
                            <span className="inline-flex items-center justify-center min-w-[18px] h-[18px] px-1 rounded-full bg-indigo-100 text-indigo-700 text-xs font-semibold">
                              {props.variables.length}
                            </span>
                          )}
                        </button>
                      )}

                      {props.onVersionHistoryClick && (
                        <button
                          type="button"
                          className="inline-flex items-center gap-1.5 h-7 px-2.5 rounded-md text-xs font-medium text-gray-700 hover:bg-white hover:text-gray-900 hover:shadow-sm transition-all cursor-pointer"
                          onClick={props.onVersionHistoryClick}
                          title={translator.translateText("Version History")}
                          data-testid="dashboard-version-history-button"
                        >
                          <Icon icon={IconProp.Clock} className="w-3.5 h-3.5" />
                          <span>{translator.translateText("History")}</span>
                          {props.versionCount && props.versionCount > 0 ? (
                            <span className="text-xs font-medium text-gray-500 tabular-nums">
                              ({translator.formatNumber(props.versionCount)})
                            </span>
                          ) : (
                            <></>
                          )}
                        </button>
                      )}
                    </div>

                    {/* Commit actions */}
                    <div className="flex items-center gap-2">
                      <Button
                        title="Cancel"
                        buttonStyle={ButtonStyleType.OUTLINE}
                        buttonSize={ButtonSize.Small}
                        onClick={() => {
                          if (props.hasUnsavedChanges === false) {
                            props.onCancelEditClick();
                            return;
                          }

                          setShowCancelModal(true);
                        }}
                      />
                      <Button
                        title="Save Changes"
                        icon={IconProp.Check}
                        buttonStyle={ButtonStyleType.PRIMARY}
                        buttonSize={ButtonSize.Small}
                        /*
                         * Keep the shortcut hint visible throughout edit mode so
                         * Save Changes keeps a constant width when the first
                         * edit flips Editing to Unsaved changes (#7403).
                         */
                        shortcutHint={historyShortcuts.save}
                        isShortcutHintVisualOnly={true}
                        ariaKeyShortcuts={historyShortcuts.saveAriaKeyShortcut}
                        onClick={props.onSaveClick}
                      />
                    </div>
                  </div>
                )}

                {isSaving && (
                  <div className="flex items-center gap-2">
                    <Loader />
                    <span className="text-xs text-gray-500">
                      {translator.translateText("Saving...")}
                    </span>
                  </div>
                )}
              </div>
            ) : (
              <></>
            )}

            {/*
             * The screen's controls, then the ⋯ menu: last of the row, in
             * view and edit mode alike, and on a phone beside the name.
             * Full Screen is a square like the ⋯ menu's, and its words are
             * in the menu too. Full screen, the way back says its words -
             * Exit Full Screen, with the Escape that does the same - and
             * Fill the Screen asks for the browser's own full screen where
             * the browser could and has not yet.
             */}
            <div
              className="flex shrink-0 items-center gap-1.5"
              data-testid={DASHBOARD_TOOLBAR_SCREEN_TEST_ID}
            >
              {props.isFullScreen ? (
                <>
                  {props.canFillScreen && props.onFillScreenClick ? (
                    <button
                      type="button"
                      className={DASHBOARD_TOOLBAR_SQUARE_BUTTON_CLASS_NAME}
                      title={translator.translateText("Fill the Screen")}
                      aria-label={translator.translateText("Fill the Screen")}
                      onClick={props.onFillScreenClick}
                      data-testid={DASHBOARD_FILL_SCREEN_BUTTON_TEST_ID}
                    >
                      <Icon
                        icon={IconProp.Expand}
                        className="w-4 h-4 text-gray-500"
                      />
                    </button>
                  ) : (
                    <></>
                  )}
                  <Button
                    title="Exit Full Screen"
                    icon={IconProp.Collapse}
                    buttonStyle={ButtonStyleType.NORMAL}
                    buttonSize={ButtonSize.Small}
                    shortcutHint="Esc"
                    isTitleHiddenOnPhone={true}
                    onClick={props.onExitFullScreenClick}
                    dataTestId={DASHBOARD_EXIT_FULL_SCREEN_BUTTON_TEST_ID}
                  />
                </>
              ) : (
                <button
                  type="button"
                  className={DASHBOARD_TOOLBAR_SQUARE_BUTTON_CLASS_NAME}
                  title={translator.translateText("Full Screen")}
                  aria-label={translator.translateText("Full Screen")}
                  onClick={props.onFullScreenClick}
                  data-testid={DASHBOARD_FULL_SCREEN_BUTTON_TEST_ID}
                >
                  <Icon
                    icon={IconProp.Expand}
                    className="w-4 h-4 text-gray-500"
                  />
                </button>
              )}

              {/*
               * More menu: Edit, Share, Full Screen and Open in New Tab, in
               * view mode.
               */}
              {!isEditMode && (
                <MoreMenu
                  menuIcon={IconProp.EllipsisHorizontal}
                  elementToBeShownInsteadOfButton={
                    <button
                      type="button"
                      className={DASHBOARD_TOOLBAR_SQUARE_BUTTON_CLASS_NAME}
                      title={translator.translateText("More dashboard options")}
                      aria-label={translator.translateText(
                        "More dashboard options",
                      )}
                    >
                      <Icon
                        icon={IconProp.EllipsisHorizontal}
                        className="w-4 h-4 text-gray-500"
                      />
                    </button>
                  }
                >
                  {props.canEditDashboard ||
                  props.editDashboardDisabledReason ? (
                    <MoreMenuItem
                      text={"Edit Dashboard"}
                      icon={IconProp.Pencil}
                      key={"edit"}
                      isDisabled={!props.canEditDashboard}
                      tooltip={
                        props.canEditDashboard
                          ? undefined
                          : props.editDashboardDisabledReason
                      }
                      isTooltipTranslated={true}
                      onClick={props.onEditClick}
                    />
                  ) : (
                    <></>
                  )}
                  {props.onShareClick ? (
                    <MoreMenuItem
                      text={"Share"}
                      icon={IconProp.Share}
                      key={"share"}
                      onClick={props.onShareClick}
                    />
                  ) : (
                    <></>
                  )}
                  {props.onVersionHistoryClick ? (
                    <MoreMenuItem
                      text={"Version History"}
                      icon={IconProp.Clock}
                      key={"version-history"}
                      onClick={props.onVersionHistoryClick}
                    />
                  ) : (
                    <></>
                  )}
                  {props.isFullScreen ? (
                    <MoreMenuItem
                      text={"Exit Full Screen"}
                      icon={IconProp.Collapse}
                      key={"exit-full-screen"}
                      onClick={() => {
                        props.onExitFullScreenClick?.();
                      }}
                    />
                  ) : (
                    <MoreMenuItem
                      text={"Full Screen"}
                      icon={IconProp.Expand}
                      key={"fullscreen"}
                      onClick={props.onFullScreenClick}
                    />
                  )}
                  {props.onOpenInNewTabClick ? (
                    <MoreMenuItem
                      text={"Open in New Tab"}
                      icon={IconProp.ExternalLink}
                      key={"open-in-new-tab"}
                      onClick={props.onOpenInNewTabClick}
                    />
                  ) : (
                    <></>
                  )}
                </MoreMenu>
              )}
            </div>
          </div>
        </div>

        {/*
         * While editing: what everyone who opens the dashboard starts on,
         * and how tall its rows are, set on purpose and saved with the rest
         * of it. Once it has a widget, as the viewer's own time range and
         * auto-refresh: an empty dashboard has nothing to open on a range,
         * and its editor has only one thing to do - add a widget.
         */}
        {isEditMode &&
        hasComponents &&
        props.canEditDashboard &&
        props.onDashboardDefaultsChange ? (
          <DashboardDefaultsBar
            timeRange={editedDefaultTimeRange}
            refreshInterval={editedDefaultAutoRefreshInterval}
            rowHeight={getDashboardRowHeight(
              props.dashboardViewConfig.rowHeight,
            )}
            onTimeRangeChange={(timeRange: TimeRange) => {
              props.onDashboardDefaultsChange?.({ timeRange });
            }}
            onRefreshIntervalChange={(refreshInterval: AutoRefreshInterval) => {
              props.onDashboardDefaultsChange?.({ refreshInterval });
            }}
            onRowHeightChange={(rowHeight: DashboardRowHeight) => {
              props.onDashboardDefaultsChange?.({ rowHeight });
            }}
          />
        ) : (
          <></>
        )}
      </div>

      {/*
       * Cancel with unsaved changes. The question says what Discard Changes
       * does, and opens with the sentence leaving the board opens with
       * ("Leave without saving?", DashboardView). It was "Are you sure?" -
       * "Are you sure you want to cancel?": asked twice, and "cancel" could
       * mean the edit or the question.
       */}
      {showCancelModal ? (
        <ConfirmModal
          title={"Discard unsaved changes?"}
          description={
            "You have unsaved changes to this dashboard. If you discard them, the dashboard goes back to how it was last saved."
          }
          submitButtonType={ButtonStyleType.DANGER}
          submitButtonText={"Discard Changes"}
          closeButtonText={"Keep Editing"}
          onSubmit={() => {
            props.onCancelEditClick();
            setShowCancelModal(false);
          }}
          onClose={() => {
            setShowCancelModal(false);
          }}
        />
      ) : (
        <></>
      )}

      {showAddWidgetModal ? (
        <AddWidgetModal
          onAddComponentClick={(type: DashboardComponentType) => {
            props.onAddComponentClick(type);
          }}
          onClose={() => {
            setShowAddWidgetModal(false);
          }}
        />
      ) : (
        <></>
      )}

      {showVariablesModal && props.onVariablesDefinitionChange ? (
        <DashboardVariablesModal
          variables={props.variables || []}
          telemetryAttributeOptions={props.telemetryAttributeOptions || []}
          onClose={() => {
            setShowVariablesModal(false);
          }}
          onSave={(updated: Array<DashboardVariable>) => {
            props.onVariablesDefinitionChange?.(updated);
            setShowVariablesModal(false);
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default DashboardToolbar;
