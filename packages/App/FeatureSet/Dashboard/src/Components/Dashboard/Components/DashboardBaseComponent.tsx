import React, {
  ComponentType,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardChartComponent from "./DashboardChartComponent";
import DashboardValueComponent from "./DashboardValueComponent";
import DashboardTextComponent from "./DashboardTextComponent";
import DashboardClockComponent from "./DashboardClockComponent";
import DashboardTableComponent from "./DashboardTableComponent";
import { DashboardWidgetIdContext } from "./DashboardWidgetColumns";
import { DashboardWidgetPreviewProvider } from "./DashboardWidgetPreview";
import DashboardGaugeComponent from "./DashboardGaugeComponent";
import DashboardDataSourceChartComponent from "./DashboardDataSourceChartComponent";
import DashboardDataSourceValueComponent from "./DashboardDataSourceValueComponent";
import DashboardDataSourceGaugeComponent from "./DashboardDataSourceGaugeComponent";
import DashboardDataSourceTableComponent from "./DashboardDataSourceTableComponent";
import DashboardSloComponent from "./DashboardSloComponent";
import DashboardSloListComponent from "./DashboardSloListComponent";
import DashboardLogStreamComponent from "./DashboardLogStreamComponent";
import {
  lazyDashboardWidget,
  LazyDashboardWidgetShape,
} from "./LazyDashboardWidget";
import DashboardTraceListComponent from "./DashboardTraceListComponent";
import DashboardIncidentListComponent from "./DashboardIncidentListComponent";
import DashboardAlertListComponent from "./DashboardAlertListComponent";
import DashboardMonitorListComponent from "./DashboardMonitorListComponent";
import DashboardKubernetesPodListComponent from "./DashboardKubernetesPodListComponent";
import DashboardKubernetesNodeListComponent from "./DashboardKubernetesNodeListComponent";
import DashboardKubernetesNamespaceListComponent from "./DashboardKubernetesNamespaceListComponent";
import DashboardKubernetesDeploymentListComponent from "./DashboardKubernetesDeploymentListComponent";
import DashboardKubernetesStatefulSetListComponent from "./DashboardKubernetesStatefulSetListComponent";
import DashboardKubernetesDaemonSetListComponent from "./DashboardKubernetesDaemonSetListComponent";
import DashboardKubernetesJobListComponent from "./DashboardKubernetesJobListComponent";
import DashboardKubernetesCronJobListComponent from "./DashboardKubernetesCronJobListComponent";
import DashboardDockerHostListComponent from "./DashboardDockerHostListComponent";
import DashboardDockerContainerListComponent from "./DashboardDockerContainerListComponent";
import DashboardDockerImageListComponent from "./DashboardDockerImageListComponent";
import DashboardDockerNetworkListComponent from "./DashboardDockerNetworkListComponent";
import DashboardDockerVolumeListComponent from "./DashboardDockerVolumeListComponent";
import DashboardPodmanHostListComponent from "./DashboardPodmanHostListComponent";
import DashboardPodmanContainerListComponent from "./DashboardPodmanContainerListComponent";
import DashboardPodmanImageListComponent from "./DashboardPodmanImageListComponent";
import DashboardPodmanNetworkListComponent from "./DashboardPodmanNetworkListComponent";
import DashboardPodmanVolumeListComponent from "./DashboardPodmanVolumeListComponent";
import DashboardHostListComponent from "./DashboardHostListComponent";
import DashboardProxmoxNodeListComponent from "./DashboardProxmoxNodeListComponent";
import DashboardProxmoxGuestListComponent from "./DashboardProxmoxGuestListComponent";
import DashboardVMwareHostListComponent from "./DashboardVMwareHostListComponent";
import DashboardVMwareVirtualMachineListComponent from "./DashboardVMwareVirtualMachineListComponent";
import DashboardXcpNgHostListComponent from "./DashboardXcpNgHostListComponent";
import DashboardXcpNgVmListComponent from "./DashboardXcpNgVmListComponent";
import DashboardDockerSwarmNodeListComponent from "./DashboardDockerSwarmNodeListComponent";
import DashboardDockerSwarmServiceListComponent from "./DashboardDockerSwarmServiceListComponent";
import DashboardCephOsdListComponent from "./DashboardCephOsdListComponent";
import DashboardCephPoolListComponent from "./DashboardCephPoolListComponent";
import DashboardStorageArrayVolumeListComponent from "./DashboardStorageArrayVolumeListComponent";
import DashboardStorageArrayHardwareListComponent from "./DashboardStorageArrayHardwareListComponent";
import DashboardNetworkMapComponent from "./DashboardNetworkMapComponent";
import DashboardHtmlComponent from "./DashboardHtmlComponent";
import DashboardWidgetFallback, {
  COMPACT_WIDGET_FALLBACK_HEIGHT_IN_PX,
  DashboardWidgetProblem,
} from "./DashboardWidgetFallback";
import ContainedErrorBoundary, {
  ContainedErrorFallbackProps,
} from "Common/UI/Components/ContainedErrorBoundary/ContainedErrorBoundary";
import { GetReactElementFunction } from "Common/UI/Types/FunctionTypes";
import DashboardViewConfig from "Common/Types/Dashboard/DashboardViewConfig";
import ObjectID from "Common/Types/ObjectID";
import DashboardComponentType, {
  isDashboardComponentType,
} from "Common/Types/Dashboard/DashboardComponentType";
import RangeStartAndEndDateTime from "Common/Types/Time/RangeStartAndEndDateTime";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import useTranslator from "Common/UI/Utils/UseTranslator";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { getWidgetTypeBadgeText } from "../Toolbar/WidgetCatalog";
import { DashboardWidgetSortColumns } from "Common/Types/Dashboard/DashboardWidgetSort";
import {
  GridDndMode,
  ResizeDirection,
  getResizeCursor,
} from "Common/UI/Utils/UseDashboardGridDnd";

export interface DashboardBaseComponentProps {
  componentId: ObjectID;
  isEditMode: boolean;
  isSelected: boolean;
  key: string;
  onComponentUpdate: (component: DashboardBaseComponent) => void;
  totalCurrentDashboardWidthInPx: number;
  dashboardCanvasTopInPx: number;
  dashboardCanvasLeftInPx: number;
  dashboardCanvasWidthInPx: number;
  dashboardCanvasHeightInPx: number;
  dashboardComponentHeightInPx: number;
  dashboardComponentWidthInPx: number;
  dashboardViewConfig: DashboardViewConfig;
  dashboardStartAndEndDate: RangeStartAndEndDateTime;
  metricTypes: Array<MetricType>;
  refreshTick?: number | undefined;
  /*
   * Dashboard-wide crosshair-sync channel for metric chart widgets (the
   * dashboard id) — see ChartGroup.syncId.
   */
  chartSyncId?: string | undefined;
  variables?: Array<DashboardVariable> | undefined;
  /*
   * Drag-to-zoom on a time-series widget retimes the WHOLE dashboard —
   * a spike is investigated across every panel at once, the way Traces
   * and Logs already work. The shell owns the range, so the widget hands
   * the selected window up rather than narrowing itself.
   */
  onDashboardTimeRangeSelect?:
    | ((startTime: Date, endTime: Date) => void)
    | undefined;
  /*
   * Double-click on a time-series widget: undo the zoom and put the
   * dashboard back on the range it had before the first drag.
   */
  onDashboardTimeRangeReset?: (() => void) | undefined;
  /*
   * True while a drag-selection is narrowing the board. Widgets use it to
   * decide whether a reset gesture has anything to undo — see the chart
   * library's onTimeRangeReset for why an idle handler is not free.
   */
  isDashboardTimeRangeZoomed?: boolean | undefined;
  /*
   * The board is one turn of a playlist on a screen (issue #5235): a
   * display nobody drives. Its widgets draw their data and nothing to act
   * on - no drag-to-zoom and no "Drag to zoom", no Investigate, no Open in
   * Explorer, no series menus. A drawer those open would land under the
   * player, which covers the whole window; the dashboard's own page is
   * where a reader digs in.
   */
  isPlayback?: boolean | undefined;
  /*
   * Drawn by the widget settings' live preview (issue #6859), over a board
   * being edited: the widget draws as a reader sees it, with nothing that
   * leaves the page. The widget and every part of it read it through
   * useIsDashboardWidgetPreview (DashboardWidgetPreview).
   */
  isPreview?: boolean | undefined;
  /*
   * The dashboard the widget is on. A viewer's sort of a list or table
   * widget is remembered per widget on this dashboard (issue #5082).
   */
  dashboardId?: string | undefined;
  /*
   * Handed in only by the widget settings' live preview: a click on a
   * column header sets the widget's own sort (`arguments.sort`, null for
   * its built-in order) instead of the viewer's pick.
   */
  onWidgetSortChange?: ((sort: string | null) => void) | undefined;
  /*
   * Also only the live preview's: a widget whose sortable columns are its
   * own - a metric table's, a Data Source table's, a trace table's - says
   * what they are, so the Sort setting can offer them.
   */
  onWidgetSortColumnsChange?:
    | ((sortColumns: DashboardWidgetSortColumns) => void)
    | undefined;
}

export interface ComponentProps extends DashboardBaseComponentProps {
  onClick: () => void;
  /** Set while THIS widget is being dragged or resized. */
  dndActiveMode: GridDndMode | null;
  /** True while any widget on the board has an active gesture. */
  isAnyGestureActive: boolean;
  onMovePointerDown: (event: React.PointerEvent) => void;
  onResizePointerDown: (
    event: React.PointerEvent,
    direction: ResizeDirection,
  ) => void;
  /*
   * Opens this widget's settings in edit mode. Offered by a widget that
   * cannot be drawn (DashboardWidgetFallback), and handed in only to
   * someone who may edit the dashboard.
   */
  onEditWidgetClick?: (() => void) | undefined;
}

/*
 * The widgets a public dashboard cannot draw - logs, traces, security
 * events, product analytics and cloud costs
 * (PUBLIC_DASHBOARD_UNDRAWN_WIDGET_TYPES) - each a file of its own, loaded
 * the first time a board draws one (LazyDashboardWidget): there, each only
 * says under its title that it is not available, and a public dashboard's
 * visitor no longer downloads them, and the models they read, before the
 * board draws.
 */
const DashboardLogChartComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardLogChartComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
});

const DashboardSecurityEventsListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardSecurityEventsListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardSecurityEventsFlowComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardSecurityEventsFlowComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Chart,
  });

const DashboardProductAnalyticsFunnelComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardProductAnalyticsFunnelComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Chart,
  });

const DashboardProductAnalyticsRetentionComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardProductAnalyticsRetentionComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Chart,
  });

const DashboardCloudCostComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardCloudCostComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
});

const DashboardTraceChartComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardTraceChartComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
});

const DashboardTraceTableComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardTraceTableComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

/**
 * Which concrete widget renders for each component type. Every entry
 * receives the full ComponentProps spread plus its own `component`.
 */
const WIDGET_BY_TYPE: Partial<
  Record<DashboardComponentType, ComponentType<any>>
> = {
  [DashboardComponentType.Text]: DashboardTextComponent,
  [DashboardComponentType.Clock]: DashboardClockComponent,
  [DashboardComponentType.Chart]: DashboardChartComponent,
  [DashboardComponentType.Value]: DashboardValueComponent,
  [DashboardComponentType.Table]: DashboardTableComponent,
  [DashboardComponentType.Gauge]: DashboardGaugeComponent,
  [DashboardComponentType.DataSourceChart]: DashboardDataSourceChartComponent,
  [DashboardComponentType.DataSourceValue]: DashboardDataSourceValueComponent,
  [DashboardComponentType.DataSourceGauge]: DashboardDataSourceGaugeComponent,
  [DashboardComponentType.DataSourceTable]: DashboardDataSourceTableComponent,
  [DashboardComponentType.LogStream]: DashboardLogStreamComponent,
  [DashboardComponentType.LogChart]: DashboardLogChartComponent,
  [DashboardComponentType.SecurityEventsList]:
    DashboardSecurityEventsListComponent,
  [DashboardComponentType.SecurityEventsFlow]:
    DashboardSecurityEventsFlowComponent,
  [DashboardComponentType.ProductAnalyticsFunnel]:
    DashboardProductAnalyticsFunnelComponent,
  [DashboardComponentType.CloudCost]: DashboardCloudCostComponent,
  [DashboardComponentType.ProductAnalyticsRetention]:
    DashboardProductAnalyticsRetentionComponent,
  [DashboardComponentType.TraceList]: DashboardTraceListComponent,
  [DashboardComponentType.TraceChart]: DashboardTraceChartComponent,
  [DashboardComponentType.TraceTable]: DashboardTraceTableComponent,
  [DashboardComponentType.IncidentList]: DashboardIncidentListComponent,
  [DashboardComponentType.AlertList]: DashboardAlertListComponent,
  [DashboardComponentType.MonitorList]: DashboardMonitorListComponent,
  [DashboardComponentType.Slo]: DashboardSloComponent,
  [DashboardComponentType.SloList]: DashboardSloListComponent,
  [DashboardComponentType.KubernetesPodList]:
    DashboardKubernetesPodListComponent,
  [DashboardComponentType.KubernetesNodeList]:
    DashboardKubernetesNodeListComponent,
  [DashboardComponentType.KubernetesNamespaceList]:
    DashboardKubernetesNamespaceListComponent,
  [DashboardComponentType.KubernetesDeploymentList]:
    DashboardKubernetesDeploymentListComponent,
  [DashboardComponentType.KubernetesStatefulSetList]:
    DashboardKubernetesStatefulSetListComponent,
  [DashboardComponentType.KubernetesDaemonSetList]:
    DashboardKubernetesDaemonSetListComponent,
  [DashboardComponentType.KubernetesJobList]:
    DashboardKubernetesJobListComponent,
  [DashboardComponentType.KubernetesCronJobList]:
    DashboardKubernetesCronJobListComponent,
  [DashboardComponentType.DockerHostList]: DashboardDockerHostListComponent,
  [DashboardComponentType.DockerContainerList]:
    DashboardDockerContainerListComponent,
  [DashboardComponentType.DockerImageList]: DashboardDockerImageListComponent,
  [DashboardComponentType.DockerNetworkList]:
    DashboardDockerNetworkListComponent,
  [DashboardComponentType.DockerVolumeList]: DashboardDockerVolumeListComponent,
  [DashboardComponentType.PodmanHostList]: DashboardPodmanHostListComponent,
  [DashboardComponentType.PodmanContainerList]:
    DashboardPodmanContainerListComponent,
  [DashboardComponentType.PodmanImageList]: DashboardPodmanImageListComponent,
  [DashboardComponentType.PodmanNetworkList]:
    DashboardPodmanNetworkListComponent,
  [DashboardComponentType.PodmanVolumeList]: DashboardPodmanVolumeListComponent,
  [DashboardComponentType.HostList]: DashboardHostListComponent,
  [DashboardComponentType.ProxmoxNodeList]: DashboardProxmoxNodeListComponent,
  [DashboardComponentType.ProxmoxGuestList]: DashboardProxmoxGuestListComponent,
  [DashboardComponentType.VMwareHostList]: DashboardVMwareHostListComponent,
  [DashboardComponentType.VMwareVirtualMachineList]:
    DashboardVMwareVirtualMachineListComponent,
  [DashboardComponentType.XcpNgHostList]: DashboardXcpNgHostListComponent,
  [DashboardComponentType.XcpNgVmList]: DashboardXcpNgVmListComponent,
  [DashboardComponentType.DockerSwarmNodeList]:
    DashboardDockerSwarmNodeListComponent,
  [DashboardComponentType.DockerSwarmServiceList]:
    DashboardDockerSwarmServiceListComponent,
  [DashboardComponentType.CephOsdList]: DashboardCephOsdListComponent,
  [DashboardComponentType.CephPoolList]: DashboardCephPoolListComponent,
  [DashboardComponentType.StorageArrayVolumeList]:
    DashboardStorageArrayVolumeListComponent,
  [DashboardComponentType.StorageArrayHardwareList]:
    DashboardStorageArrayHardwareListComponent,
  [DashboardComponentType.NetworkMap]: DashboardNetworkMapComponent,
  [DashboardComponentType.Html]: DashboardHtmlComponent,
};

export const WIDGET_TYPE_BADGE_TEST_ID: string = "dashboard-widget-type";

// The type badge's box while the board is edited: 32px down, under the drag bar, 6px in from the line's end.
export const WIDGET_TYPE_BADGE_BOX_CLASS_NAME: string =
  "pointer-events-none absolute right-1.5 top-8 z-20";

export const WIDGET_EDIT_BUTTON_TEST_ID: string = "dashboard-widget-edit";

export const WIDGET_DRAG_BAR_TEST_ID: string = "dashboard-widget-drag-bar";

/*
 * While the board is edited, a widget's settings open from this button as
 * well as from a click on the widget: Tab reaches it and Enter opens them
 * (#9222). It sits in the drag bar's end, over the drag surface, and shows
 * quietly in edit mode (rising to full contrast on hover, selection, or focus).
 */
export const WIDGET_EDIT_BUTTON_CLASS_NAME: string =
  "absolute right-1 top-0.5 z-30 flex h-6 w-6 items-center justify-center rounded-md bg-white/90 text-gray-500 shadow-sm ring-1 ring-gray-200 transition-opacity hover:text-gray-900 focus:outline-none focus-visible:opacity-100 focus-visible:ring-2 focus-visible:ring-indigo-500";

/*
 * Label for a widget's edit-mode drag bar. Compact 1-row value tiles drop
 * their inner title when edit-mode padding compacts their body, so their drag
 * bar carries the tile's own title (e.g. "Request Rate") to keep them
 * identifiable. Taller widgets and text blocks already render their title
 * right beneath the bar, so their drag bar shows the translated widget type
 * (e.g. "Chart", "Text") without duplicating the heading.
 */
const getWidgetBarLabel: (
  component: DashboardBaseComponent,
  fallbackTypeName: string,
  componentHeightInPx: number,
) => string = (
  component: DashboardBaseComponent,
  fallbackTypeName: string,
  componentHeightInPx: number,
): string => {
  const isCompactValueTile: boolean =
    (component.componentType === DashboardComponentType.Value ||
      component.componentType === DashboardComponentType.DataSourceValue) &&
    componentHeightInPx < 100;

  if (!isCompactValueTile) {
    return fallbackTypeName;
  }

  const args: Record<string, unknown> =
    (component.arguments as Record<string, unknown> | undefined) || {};

  for (const key of ["title", "chartTitle"]) {
    const raw: unknown = args[key];

    if (typeof raw === "string" && raw.trim().length > 0) {
      return raw.trim();
    }
  }

  return fallbackTypeName;
};

interface ResizeHandleSpec {
  direction: ResizeDirection;
  style: React.CSSProperties;
}

/**
 * Hit areas for the eight resize handles. They hang slightly outside the
 * card (the grid gap is 10px, so a 5px overhang never reaches a
 * neighbour).
 */
const RESIZE_HANDLES: Array<ResizeHandleSpec> = [
  {
    direction: "n",
    style: { top: "-4px", left: "14px", right: "14px", height: "8px" },
  },
  {
    direction: "s",
    style: { bottom: "-4px", left: "14px", right: "14px", height: "8px" },
  },
  {
    direction: "e",
    style: { right: "-4px", top: "14px", bottom: "14px", width: "8px" },
  },
  {
    direction: "w",
    style: { left: "-4px", top: "14px", bottom: "14px", width: "8px" },
  },
  {
    direction: "ne",
    style: { top: "-5px", right: "-5px", width: "14px", height: "14px" },
  },
  {
    direction: "nw",
    style: { top: "-5px", left: "-5px", width: "14px", height: "14px" },
  },
  {
    direction: "se",
    style: { bottom: "-5px", right: "-5px", width: "14px", height: "14px" },
  },
  {
    direction: "sw",
    style: { bottom: "-5px", left: "-5px", width: "14px", height: "14px" },
  },
];

const DashboardBaseComponentElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const component: DashboardBaseComponent | undefined = (
    props.dashboardViewConfig.components || []
  ).find((c: DashboardBaseComponent) => {
    return c.componentId.toString() === props.componentId.toString();
  });

  const [isHovered, setIsHovered] = useState<boolean>(false);
  const translator: Translator = useTranslator();

  /*
   * Gone from the config under it: the settings preview of a widget that
   * was just deleted, for the render before its dialog closes.
   */
  if (!component) {
    return <></>;
  }

  // Boolean() so a JS caller passing undefined reads as inactive, not active.
  const isActive: boolean = Boolean(props.dndActiveMode);
  const isMoving: boolean = props.dndActiveMode === "move";

  const showHandles: boolean =
    props.isEditMode && (props.isSelected || isHovered || isActive);

  const isPlainTextWidget: boolean =
    component.componentType === DashboardComponentType.Text &&
    !(component.arguments as { isMarkdown?: boolean } | undefined)?.isMarkdown;
  const isBorderlessHeading: boolean = isPlainTextWidget && !props.isEditMode;

  // ── card styling ──────────────────────────────────────────────────────

  let borderClass: string = "border-gray-200";
  let extraClass: string = "";

  if (isActive) {
    borderClass = "border-indigo-500";
    extraClass = "ring-2 ring-indigo-500/30";
  } else if (props.isSelected && props.isEditMode) {
    borderClass = "border-indigo-500";
    extraClass = "ring-2 ring-indigo-500/20";
  } else if (props.isEditMode && isHovered) {
    borderClass = "border-indigo-300";
  } else if (props.isEditMode) {
    borderClass = "border-dashed border-indigo-200";
  }

  const className: string = isBorderlessHeading
    ? "relative w-full h-full overflow-hidden"
    : [
        "relative rounded-xl bg-white border overflow-hidden w-full h-full",
        borderClass,
        extraClass,
      ].join(" ");

  const cardShadow: string = isBorderlessHeading
    ? "none"
    : isActive
      ? "var(--ou-card-shadow-dragging, 0 20px 40px -8px rgba(79,70,229,0.18), 0 8px 16px -4px rgba(0,0,0,0.1))"
      : props.isSelected && props.isEditMode
        ? "var(--ou-card-shadow-selected, 0 4px 12px -2px rgba(79,70,229,0.12), 0 2px 4px -1px rgba(0,0,0,0.04))"
        : "var(--ou-card-shadow, 0 2px 8px -2px rgba(0,0,0,0.06), 0 1px 3px -1px rgba(0,0,0,0.04))";

  // ── chrome ────────────────────────────────────────────────────────────

  const getEditOverlay: GetReactElementFunction = (): ReactElement => {
    if (!props.isEditMode) {
      return <></>;
    }
    return (
      <div
        className="absolute inset-0 z-10"
        style={{
          cursor: isMoving ? "grabbing" : "grab",
          touchAction: "none",
        }}
        onPointerDown={(event: React.PointerEvent) => {
          props.onMovePointerDown(event);
        }}
      />
    );
  };

  const getHeaderBar: GetReactElementFunction = (): ReactElement => {
    if (!props.isEditMode) {
      return <></>;
    }

    const typeBadgeText: string = getWidgetTypeBadgeText(
      component.componentType,
      translator,
    );
    const barLabel: string = getWidgetBarLabel(
      component,
      typeBadgeText,
      props.dashboardComponentHeightInPx,
    );

    return (
      <div
        data-testid={WIDGET_DRAG_BAR_TEST_ID}
        className={`absolute top-0 left-0 right-0 z-20 flex items-center gap-1.5 px-2 pr-8 pointer-events-none border-b transition-colors ${
          showHandles
            ? "bg-indigo-50 border-indigo-200"
            : "bg-gray-50 border-gray-200"
        }`}
        style={{
          height: "28px",
        }}
      >
        <div
          className={`flex shrink-0 items-center ${
            showHandles ? "text-indigo-500" : "text-gray-400"
          }`}
          aria-hidden="true"
        >
          <svg width="10" height="12" viewBox="0 0 10 12" fill="none">
            <circle cx="3" cy="2.5" r="1.1" fill="currentColor" />
            <circle cx="7" cy="2.5" r="1.1" fill="currentColor" />
            <circle cx="3" cy="6" r="1.1" fill="currentColor" />
            <circle cx="7" cy="6" r="1.1" fill="currentColor" />
            <circle cx="3" cy="9.5" r="1.1" fill="currentColor" />
            <circle cx="7" cy="9.5" r="1.1" fill="currentColor" />
          </svg>
        </div>
        {barLabel ? (
          <span
            className={`min-w-0 truncate text-xs font-medium ${
              showHandles ? "text-indigo-700" : "text-gray-600"
            }`}
          >
            {barLabel}
          </span>
        ) : null}
      </div>
    );
  };

  const getEditButton: GetReactElementFunction = (): ReactElement => {
    if (!props.isEditMode || isActive) {
      return <></>;
    }

    const editWidget: string =
      translator.translateText("Edit widget") || "Edit widget";

    return (
      <button
        type="button"
        data-testid={WIDGET_EDIT_BUTTON_TEST_ID}
        aria-label={editWidget}
        title={editWidget}
        className={`${WIDGET_EDIT_BUTTON_CLASS_NAME} ${
          showHandles ? "opacity-100" : "opacity-75 hover:opacity-100"
        }`}
        onPointerDown={(event: React.PointerEvent) => {
          // A press on the button is not the start of a drag.
          event.stopPropagation();
        }}
        onClick={(event: React.MouseEvent) => {
          event.stopPropagation();
          props.onClick();
        }}
      >
        <Icon icon={IconProp.Settings} className="h-3.5 w-3.5" />
      </button>
    );
  };

  /*
   * Which kind of widget it is, while the board is edited: its name as the
   * catalog gives it, in the reader's language (issue #6720), as its
   * settings' badge says it - cut at its end on a narrow widget.
   */
  const getTypeBadge: GetReactElementFunction = (): ReactElement => {
    if (!props.isEditMode || isActive || (!props.isSelected && !isHovered)) {
      return <></>;
    }

    const typeBadgeText: string = getWidgetTypeBadgeText(
      component.componentType,
      translator,
    );

    if (!typeBadgeText) {
      return <></>;
    }

    /*
     * Under the drag bar, at the line's end: the right of a card read from
     * the left, the left of one read from the right (right-1.5 is the end
     * on such a page) - over the title's end, not over its first words.
     */
    return (
      <div
        className={WIDGET_TYPE_BADGE_BOX_CLASS_NAME}
        style={{
          maxWidth: "calc(100% - 12px)",
        }}
      >
        <span
          className="block truncate px-1.5 py-0.5 rounded text-xs font-medium"
          style={{
            background:
              "color-mix(in srgb, var(--ou-surface-secondary, #f1f5f9) 90%, transparent)",
            color: "var(--ou-text-muted, #64748b)",
          }}
          data-testid={WIDGET_TYPE_BADGE_TEST_ID}
        >
          {typeBadgeText}
        </span>
      </div>
    );
  };

  const getResizeHandles: GetReactElementFunction = (): ReactElement => {
    if (!props.isEditMode) {
      return <></>;
    }

    if (!showHandles) {
      return (
        <div
          aria-hidden="true"
          className="pointer-events-none absolute bottom-1 right-1 z-20 text-gray-300"
        >
          <svg width="10" height="10" viewBox="0 0 10 10" fill="none">
            <path
              d="M9 4L4 9M9 7.5L7.5 9"
              stroke="currentColor"
              strokeWidth="1.25"
              strokeLinecap="round"
            />
          </svg>
        </div>
      );
    }

    const accent: string = props.isSelected
      ? "rgba(99,102,241,0.85)"
      : "rgba(99,102,241,0.55)";

    return (
      <>
        {RESIZE_HANDLES.map((handle: ResizeHandleSpec) => {
          const isCorner: boolean = handle.direction.length === 2;
          return (
            <div
              key={handle.direction}
              className="absolute z-30"
              style={{
                ...handle.style,
                cursor: getResizeCursor(handle.direction),
                touchAction: "none",
              }}
              onPointerDown={(event: React.PointerEvent) => {
                props.onResizePointerDown(event, handle.direction);
              }}
            >
              {isCorner ? (
                <div
                  className="absolute"
                  style={{
                    width: "8px",
                    height: "8px",
                    ...(handle.direction.includes("s")
                      ? { bottom: "3px" }
                      : { top: "3px" }),
                    ...(handle.direction.includes("e")
                      ? { right: "3px" }
                      : { left: "3px" }),
                    borderRight: handle.direction.includes("e")
                      ? `2px solid ${accent}`
                      : undefined,
                    borderLeft: handle.direction.includes("w")
                      ? `2px solid ${accent}`
                      : undefined,
                    borderBottom: handle.direction.includes("s")
                      ? `2px solid ${accent}`
                      : undefined,
                    borderTop: handle.direction.includes("n")
                      ? `2px solid ${accent}`
                      : undefined,
                    borderRadius: "2px",
                  }}
                />
              ) : (
                <div
                  className="absolute rounded-full"
                  style={{
                    background: accent,
                    ...(handle.direction === "n" || handle.direction === "s"
                      ? {
                          width: "32px",
                          height: "4px",
                          left: "50%",
                          transform: "translateX(-50%)",
                          ...(handle.direction === "n"
                            ? { top: "2px" }
                            : { bottom: "2px" }),
                        }
                      : {
                          width: "4px",
                          height: "32px",
                          top: "50%",
                          transform: "translateY(-50%)",
                          ...(handle.direction === "w"
                            ? { left: "2px" }
                            : { right: "2px" }),
                        }),
                  }}
                />
              )}
            </div>
          );
        })}
      </>
    );
  };

  // ── content ───────────────────────────────────────────────────────────

  /*
   * isDashboardComponentType first: a stored type is any string, and a
   * lookup of "constructor" would find Object's.
   */
  const Widget: ComponentType<any> | undefined = isDashboardComponentType(
    component.componentType,
  )
    ? WIDGET_BY_TYPE[component.componentType]
    : undefined;

  const storedComponentType: string =
    typeof component.componentType === "string" ? component.componentType : "";

  const isCompactFallback: boolean =
    props.dashboardComponentHeightInPx < COMPACT_WIDGET_FALLBACK_HEIGHT_IN_PX;

  /*
   * Each widget is drawn inside its own boundary, so one that throws shows
   * DashboardWidgetFallback in its own place and the rest of the board
   * stays (issue #4571). The boundary starts over when the widget's config
   * changes (an edit), and on a refresh or a new time range, so a failure
   * that came from one answer clears with the next.
   */
  const getWidgetContent: GetReactElementFunction = (): ReactElement => {
    if (!Widget) {
      return (
        <DashboardWidgetFallback
          problem={DashboardWidgetProblem.UnknownType}
          componentType={storedComponentType}
          isEditMode={props.isEditMode}
          isCompact={isCompactFallback}
          onEditWidgetClick={props.onEditWidgetClick}
        />
      );
    }

    return (
      <ContainedErrorBoundary
        resetKeys={[
          component,
          props.refreshTick,
          props.dashboardStartAndEndDate,
        ]}
        isCompact={isCompactFallback}
        renderFallback={(fallback: ContainedErrorFallbackProps) => {
          return (
            <DashboardWidgetFallback
              problem={DashboardWidgetProblem.Crashed}
              componentType={storedComponentType}
              isEditMode={props.isEditMode}
              isCompact={isCompactFallback}
              error={fallback.error}
              onRetry={fallback.retry}
              onEditWidgetClick={props.onEditWidgetClick}
            />
          );
        }}
      >
        {/*
         * Which widget it is, for what it keeps per widget: a table's
         * column widths (DashboardWidgetColumns). Whether it is the
         * settings' live preview, for each of its links
         * (DashboardWidgetPreview).
         */}
        <DashboardWidgetIdContext.Provider value={props.componentId.toString()}>
          <DashboardWidgetPreviewProvider isPreview={Boolean(props.isPreview)}>
            <Widget
              {...props}
              isEditMode={props.isEditMode}
              isSelected={props.isSelected}
              component={component}
            />
          </DashboardWidgetPreviewProvider>
        </DashboardWidgetIdContext.Provider>
      </ContainedErrorBoundary>
    );
  };

  return (
    <div
      className={className}
      style={{
        boxShadow: cardShadow,
        transform: isMoving ? "scale(1.02)" : "scale(1)",
        transition: isActive
          ? "transform 0.15s ease"
          : "transform 0.15s ease, box-shadow 0.2s ease, border-color 0.2s ease",
      }}
      onMouseEnter={() => {
        setIsHovered(true);
      }}
      onMouseLeave={() => {
        setIsHovered(false);
      }}
    >
      {getEditOverlay()}
      {getHeaderBar()}
      {getEditButton()}
      {getTypeBadge()}

      {/* Component content — keep padding constant in edit mode so the move
          handle and resize handles overlay without resizing the child (which
          would force charts/tables to re-measure and flicker on hover). */}
      <div
        className="w-full h-full"
        style={{
          padding: props.isEditMode
            ? "28px 12px 12px 12px"
            : isBorderlessHeading
              ? "2px 4px"
              : "12px",
        }}
      >
        {getWidgetContent()}
      </div>

      {getResizeHandles()}
    </div>
  );
};

export default DashboardBaseComponentElement;
