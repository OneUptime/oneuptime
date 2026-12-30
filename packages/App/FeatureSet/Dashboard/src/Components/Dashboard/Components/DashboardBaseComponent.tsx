import React, {
  ComponentType,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardClockComponentType from "Common/Types/Dashboard/DashboardComponents/DashboardClockComponent";
import { getClockLabel } from "Common/Utils/Dashboard/ClockWidgetFormat";
import { getValueTileSidePaddingInPx } from "Common/Utils/Dashboard/ValueWidgetLayout";
import { DashboardWidgetIdContext } from "./DashboardWidgetId";
import { DashboardWidgetPreviewProvider } from "./DashboardWidgetPreview";
import {
  DashboardWidgetRoomProvider,
  getDashboardWidgetRoom,
} from "./DashboardWidgetRoom";
import {
  lazyDashboardWidget,
  LazyDashboardWidgetComponent,
  LazyDashboardWidgetShape,
} from "./LazyDashboardWidget";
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
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import IconProp from "Common/Types/Icon/IconProp";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { DashboardWidgetSortColumns } from "Common/Types/Dashboard/DashboardWidgetSort";
import DataSourceTableResult from "Common/Types/DataSource/DataSourceTableResult";
import {
  GridDndMode,
  ResizeDirection,
  getResizeCursor,
} from "Common/UI/Utils/UseDashboardGridDnd";
import useIsOnScreen from "Common/UI/Hooks/useIsOnScreen";
import useWidgetRefreshTick from "../Utils/UseWidgetRefreshTick";
import { EmptyWidgetQuery } from "../Utils/UseWhyWidgetIsEmpty";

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
  /*
   * Also only the live preview's: a Data Source table hands over what its
   * query returned, so its settings can list the columns (issue #22006).
   */
  onWidgetTableResultChange?:
    | ((result: DataSourceTableResult) => void)
    | undefined;
  /*
   * Also only the live preview's: a Data Source widget hands over those of its
   * queries that came back empty, so the editor can say why under each (issue
   * #22007).
   */
  onWidgetEmptyQueriesChange?:
    | ((emptyQueries: ReadonlyArray<EmptyWidgetQuery>) => void)
    | undefined;
}

/*
 * A widget's type in the reader's words: its name in the widget catalog
 * (Toolbar/WidgetCatalog, getWidgetTypeBadgeText). Handed in by the page a
 * board is edited on, not imported here: a public dashboard draws this
 * frame too, is never edited, and loaded the whole catalog for it (#22197).
 */
export type GetWidgetTypeText = (
  componentType: unknown,
  translator: Translator,
) => string;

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
  /*
   * Quick actions right in the edit drag bar beside Settings: Duplicate
   * places a copy in the next free grid slot, and Delete removes the widget
   * immediately (undoable via Cmd/Ctrl+Z without a blocking confirm dialog).
   */
  onDuplicateWidgetClick?: (() => void) | undefined;
  onDeleteWidgetClick?: (() => void) | undefined;
  // What its drag bar and its badge call its type while the board is edited.
  getWidgetTypeText?: GetWidgetTypeText | undefined;
}

/*
 * Every dashboard widget is loaded in its own split chunk the first time a
 * board draws that widget type (LazyDashboardWidget), so authenticated and
 * public dashboards download only the widget bundles actually present in
 * `dashboardViewConfig` instead of shipping all 50+ widget implementations
 * upfront.
 */
const DashboardChartComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardChartComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
});

const DashboardValueComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardValueComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
});

const DashboardTextComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardTextComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
});

const DashboardClockComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardClockComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
});

const DashboardTableComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardTableComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

const DashboardGaugeComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardGaugeComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
});

const DashboardDataSourceChartComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDataSourceChartComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Chart,
  });

const DashboardDataSourceValueComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDataSourceValueComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Chart,
  });

const DashboardDataSourceGaugeComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDataSourceGaugeComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Chart,
  });

const DashboardDataSourceTableComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDataSourceTableComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardSloComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardSloComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
});

const DashboardSloListComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardSloListComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

const DashboardLogStreamComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardLogStreamComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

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

const DashboardTraceListComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardTraceListComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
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

const DashboardIncidentListComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardIncidentListComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

const DashboardAlertListComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardAlertListComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

const DashboardMonitorListComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardMonitorListComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

const DashboardKubernetesPodListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardKubernetesPodListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardKubernetesNodeListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardKubernetesNodeListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardKubernetesNamespaceListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardKubernetesNamespaceListComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardKubernetesDeploymentListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardKubernetesDeploymentListComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardKubernetesStatefulSetListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardKubernetesStatefulSetListComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardKubernetesDaemonSetListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardKubernetesDaemonSetListComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardKubernetesJobListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardKubernetesJobListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardKubernetesCronJobListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardKubernetesCronJobListComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardDockerHostListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDockerHostListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardDockerContainerListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDockerContainerListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardDockerImageListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDockerImageListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardDockerNetworkListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDockerNetworkListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardDockerVolumeListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDockerVolumeListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardPodmanHostListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardPodmanHostListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardPodmanContainerListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardPodmanContainerListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardPodmanImageListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardPodmanImageListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardPodmanNetworkListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardPodmanNetworkListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardPodmanVolumeListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardPodmanVolumeListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardHostListComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardHostListComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

const DashboardProxmoxNodeListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardProxmoxNodeListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardProxmoxGuestListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardProxmoxGuestListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardVMwareHostListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardVMwareHostListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardVMwareVirtualMachineListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardVMwareVirtualMachineListComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardXcpNgHostListComponent: ComponentType<any> = lazyDashboardWidget(
  {
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardXcpNgHostListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  },
);

const DashboardXcpNgVmListComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardXcpNgVmListComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

const DashboardDockerSwarmNodeListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDockerSwarmNodeListComponent")).default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardDockerSwarmServiceListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardDockerSwarmServiceListComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardCephOsdListComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardCephOsdListComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

const DashboardCephPoolListComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardCephPoolListComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Table,
});

const DashboardStorageArrayVolumeListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardStorageArrayVolumeListComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardStorageArrayHardwareListComponent: ComponentType<any> =
  lazyDashboardWidget({
    loadWidget: async (): Promise<ComponentType<any>> => {
      return (await import("./DashboardStorageArrayHardwareListComponent"))
        .default;
    },
    shape: LazyDashboardWidgetShape.Table,
  });

const DashboardNetworkMapComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardNetworkMapComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
});

const DashboardHtmlComponent: ComponentType<any> = lazyDashboardWidget({
  loadWidget: async (): Promise<ComponentType<any>> => {
    return (await import("./DashboardHtmlComponent")).default;
  },
  shape: LazyDashboardWidgetShape.Chart,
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

/**
 * Preload the split chunk(s) for specific widget types (or all registered
 * widgets when omitted). Useful for warming chunks of a loaded dashboard
 * config or preparing synchronous widget tests.
 */
export async function preloadDashboardWidgets(
  types?: ReadonlyArray<DashboardComponentType>,
): Promise<void> {
  const targetTypes: ReadonlyArray<DashboardComponentType> =
    types ?? (Object.keys(WIDGET_BY_TYPE) as Array<DashboardComponentType>);
  const uniqueTypes: Array<DashboardComponentType> = Array.from(
    new Set(targetTypes),
  );

  await Promise.all(
    uniqueTypes.map(async (type: DashboardComponentType): Promise<void> => {
      const widget: LazyDashboardWidgetComponent<any> | undefined =
        WIDGET_BY_TYPE[type] as LazyDashboardWidgetComponent<any> | undefined;
      if (widget?.preload) {
        await widget.preload();
      }
    }),
  );
}

export const WIDGET_TYPE_BADGE_TEST_ID: string = "dashboard-widget-type";

// The type badge's box while the board is edited: 32px down, under the drag bar, 6px in from the line's end.
export const WIDGET_TYPE_BADGE_BOX_CLASS_NAME: string =
  "pointer-events-none absolute right-1.5 top-8 z-20";

export const WIDGET_EDIT_BUTTON_TEST_ID: string = "dashboard-widget-edit";

export const WIDGET_DUPLICATE_BUTTON_TEST_ID: string =
  "dashboard-widget-duplicate";

export const WIDGET_DELETE_BUTTON_TEST_ID: string = "dashboard-widget-delete";

export const WIDGET_DRAG_BAR_TEST_ID: string = "dashboard-widget-drag-bar";

/*
 * While the board is edited, a widget's settings open from this button as
 * well as from a click on the widget: Tab reaches it and Enter opens them
 * (#9222). It sits in the drag bar's end alongside Duplicate and Delete, over
 * the drag surface, and shows quietly in edit mode (rising to full contrast on
 * hover, selection, or focus).
 */
export const WIDGET_EDIT_BUTTON_CLASS_NAME: string =
  "flex h-6 w-6 items-center justify-center rounded-md bg-white/90 text-gray-500 shadow-sm ring-1 ring-gray-200 transition-opacity hover:text-gray-900 focus:outline-none focus-visible:opacity-100 focus-visible:ring-2 focus-visible:ring-indigo-500";

const WIDGET_DUPLICATE_BUTTON_CLASS_NAME: string =
  "flex h-6 w-6 items-center justify-center rounded-md bg-white/90 text-gray-500 shadow-sm ring-1 ring-gray-200 transition-opacity hover:text-indigo-600 focus:outline-none focus-visible:opacity-100 focus-visible:ring-2 focus-visible:ring-indigo-500";

const WIDGET_DELETE_BUTTON_CLASS_NAME: string =
  "flex h-6 w-6 items-center justify-center rounded-md bg-white/90 text-gray-500 shadow-sm ring-1 ring-gray-200 transition-opacity hover:text-red-600 focus:outline-none focus-visible:opacity-100 focus-visible:ring-2 focus-visible:ring-red-500";

/*
 * WHAT THE DRAG BAR OF A SMALL WIDGET HAS ROOM FOR (issue #22008).
 *
 * One column of a laptop's board is 59px wide. The three buttons are wider
 * than that, and covered the place such a widget is dragged from with
 * Delete: a widget too narrow for them keeps the one that opens its
 * settings, which duplicate and delete it too. A name that would be cut to
 * its first letter is left out.
 */
const QUICK_ACTIONS_MIN_WIDGET_WIDTH_IN_PX: number = 120;
const DRAG_BAR_LABEL_MIN_WIDTH_IN_PX: number = 28;

// The bar beside its label: the border, the drag handle and their gaps.
const DRAG_BAR_CHROME_WIDTH_IN_PX: number = 26;

// The room the bar keeps at its end for the buttons: one (pr-8), or three (pr-24).
const DRAG_BAR_BUTTON_WIDTH_IN_PX: number = 32;
const DRAG_BAR_BUTTONS_WIDTH_IN_PX: number = 96;

// The room every widget leaves inside its card, and at the top for the drag bar while it is edited.
const WIDGET_PADDING_IN_PX: number = 12;
const EDITED_WIDGET_TOP_PADDING_IN_PX: number = 28;

// A tile that shows one number: the only widget that can be a single column wide.
const isValueTile: (component: DashboardBaseComponent) => boolean = (
  component: DashboardBaseComponent,
): boolean => {
  return (
    component.componentType === DashboardComponentType.Value ||
    component.componentType === DashboardComponentType.DataSourceValue
  );
};

/*
 * Label for a widget's edit-mode drag bar. Compact 1-row value tiles drop
 * their inner title when edit-mode padding compacts their body, so their drag
 * bar carries the tile's own title (e.g. "Request Rate") to keep them
 * identifiable. Taller widgets and text blocks already render their title
 * right beneath the bar, so their drag bar shows the translated widget type
 * (e.g. "Chart", "Text") without duplicating the heading. A clock one row
 * high has no room for its place under the bar either.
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
  if (componentHeightInPx >= 100) {
    return fallbackTypeName;
  }

  if (component.componentType === DashboardComponentType.Clock) {
    const clock: DashboardClockComponentType =
      component as DashboardClockComponentType;

    return (
      getClockLabel({
        label: clock.arguments.label,
        timezone: clock.arguments.timezone || "",
      }) || fallbackTypeName
    );
  }

  if (!isValueTile(component)) {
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
  const [isQuickActionsFocused, setIsQuickActionsFocused] =
    useState<boolean>(false);
  const translator: Translator = useTranslator();

  /*
   * The board's refreshes reach the widget only while its box is on screen
   * (UseWidgetRefreshTick, #12438): off screen it keeps what it has drawn,
   * and back on screen it reads once if it missed a refresh. A playlist's
   * turn reads every widget on each refresh, as before: the board it draws
   * out of sight ahead of its turn is then up to date when the turn comes,
   * instead of reading every widget at once as it comes on screen.
   */
  const [boxElement, setBoxElement] = useState<HTMLDivElement | null>(null);
  const isOnScreen: boolean = useIsOnScreen(boxElement, {
    isEnabled: !props.isPlayback,
  });
  const widgetRefreshTick: number | undefined = useWidgetRefreshTick({
    refreshTick: props.refreshTick,
    isOnScreen: isOnScreen,
  });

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

  // What the drag bar and the type's badge have room for (issue #22008).
  const isShortWidget: boolean = getDashboardWidgetRoom({
    widthInPx: props.dashboardComponentWidthInPx,
    heightInPx: props.dashboardComponentHeightInPx,
  }).isShort;
  const hasQuickActions: boolean =
    Boolean(props.onDuplicateWidgetClick || props.onDeleteWidgetClick) &&
    props.dashboardComponentWidthInPx >= QUICK_ACTIONS_MIN_WIDGET_WIDTH_IN_PX;

  const isPlainTextWidget: boolean =
    component.componentType === DashboardComponentType.Text &&
    !(component.arguments as { isMarkdown?: boolean } | undefined)?.isMarkdown;
  const isBorderlessHeading: boolean = isPlainTextWidget && !props.isEditMode;
  const sidePaddingInPx: number = isValueTile(component)
    ? getValueTileSidePaddingInPx(props.dashboardComponentWidthInPx)
    : WIDGET_PADDING_IN_PX;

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

  const widgetMotionClass: string = isActive
    ? "ou-dashboard-widget-active"
    : "ou-dashboard-widget";

  const className: string = isBorderlessHeading
    ? `relative w-full h-full overflow-hidden ${widgetMotionClass}`
    : [
        "relative rounded-xl bg-white border overflow-hidden w-full h-full",
        widgetMotionClass,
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

    const typeText: string =
      props.getWidgetTypeText?.(component.componentType, translator) || "";
    const barLabel: string = getWidgetBarLabel(
      component,
      typeText,
      props.dashboardComponentHeightInPx,
    );

    const showQuickActions: boolean =
      hasQuickActions && (showHandles || isQuickActionsFocused);
    const labelWidthInPx: number =
      props.dashboardComponentWidthInPx -
      DRAG_BAR_CHROME_WIDTH_IN_PX -
      (showQuickActions
        ? DRAG_BAR_BUTTONS_WIDTH_IN_PX
        : DRAG_BAR_BUTTON_WIDTH_IN_PX);

    return (
      <div
        data-testid={WIDGET_DRAG_BAR_TEST_ID}
        className={`absolute top-0 left-0 right-0 z-20 flex items-center gap-1.5 px-2 ${
          showQuickActions ? "pr-24" : "pr-8"
        } pointer-events-none border-b transition-colors ${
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
        {barLabel && labelWidthInPx >= DRAG_BAR_LABEL_MIN_WIDTH_IN_PX ? (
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
    const duplicateWidget: string =
      translator.translateText("Duplicate widget") || "Duplicate widget";
    const deleteWidget: string =
      translator.translateText("Delete widget") || "Delete widget";
    const showQuickActions: boolean = showHandles || isQuickActionsFocused;

    const stopDragPropagation: (
      event: React.PointerEvent | React.MouseEvent,
    ) => void = (event: React.PointerEvent | React.MouseEvent): void => {
      // A press on an action button is not the start of a drag.
      event.stopPropagation();
    };

    return (
      <div
        className="absolute right-1 top-0.5 z-30 flex items-center gap-1"
        onFocus={() => {
          setIsQuickActionsFocused(true);
        }}
        onBlur={(event: React.FocusEvent<HTMLDivElement>) => {
          if (
            !event.currentTarget.contains(event.relatedTarget as Node | null)
          ) {
            setIsQuickActionsFocused(false);
          }
        }}
      >
        {hasQuickActions && props.onDuplicateWidgetClick && (
          <Tooltip text="Duplicate widget">
            <button
              type="button"
              data-testid={WIDGET_DUPLICATE_BUTTON_TEST_ID}
              aria-label={duplicateWidget}
              className={`${WIDGET_DUPLICATE_BUTTON_CLASS_NAME} ${
                showQuickActions ? "opacity-100" : "opacity-0"
              }`}
              onPointerDown={stopDragPropagation}
              onMouseDown={stopDragPropagation}
              onClick={(event: React.MouseEvent) => {
                event.stopPropagation();
                props.onDuplicateWidgetClick?.();
              }}
            >
              <Icon icon={IconProp.Copy} className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
        )}

        {hasQuickActions && props.onDeleteWidgetClick && (
          <Tooltip text="Delete widget">
            <button
              type="button"
              data-testid={WIDGET_DELETE_BUTTON_TEST_ID}
              aria-label={deleteWidget}
              className={`${WIDGET_DELETE_BUTTON_CLASS_NAME} ${
                showQuickActions ? "opacity-100" : "opacity-0"
              }`}
              onPointerDown={stopDragPropagation}
              onMouseDown={stopDragPropagation}
              onClick={(event: React.MouseEvent) => {
                event.stopPropagation();
                props.onDeleteWidgetClick?.();
              }}
            >
              <Icon icon={IconProp.Trash} className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
        )}

        <Tooltip text="Edit widget">
          <button
            type="button"
            data-testid={WIDGET_EDIT_BUTTON_TEST_ID}
            aria-label={editWidget}
            className={`${WIDGET_EDIT_BUTTON_CLASS_NAME} ${
              showHandles ? "opacity-100" : "opacity-75 hover:opacity-100"
            }`}
            onPointerDown={stopDragPropagation}
            onMouseDown={stopDragPropagation}
            onClick={(event: React.MouseEvent) => {
              event.stopPropagation();
              props.onClick();
            }}
          >
            <Icon icon={IconProp.Settings} className="h-3.5 w-3.5" />
          </button>
        </Tooltip>
      </div>
    );
  };

  /*
   * Which kind of widget it is, while the board is edited: its name as the
   * catalog gives it, in the reader's language (issue #6720), as its
   * settings' badge says it - cut at its end on a narrow widget. On a short
   * one it covered what the widget shows, and the bar over it says it.
   */
  const getTypeBadge: GetReactElementFunction = (): ReactElement => {
    if (
      !props.isEditMode ||
      isActive ||
      (!props.isSelected && !isHovered) ||
      isShortWidget
    ) {
      return <></>;
    }

    const typeText: string =
      props.getWidgetTypeText?.(component.componentType, translator) || "";

    if (!typeText) {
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
          {typeText}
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
   * changes (an edit), and on a refresh that reaches the widget or a new
   * time range, so a failure that came from one answer clears with the next.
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
          widgetRefreshTick,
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
         * (DashboardWidgetPreview). How much room it has, for what it can
         * draw around its rows or its plot (DashboardWidgetRoom).
         */}
        <DashboardWidgetIdContext.Provider value={props.componentId.toString()}>
          <DashboardWidgetRoomProvider
            widthInPx={props.dashboardComponentWidthInPx}
            heightInPx={props.dashboardComponentHeightInPx}
          >
            <DashboardWidgetPreviewProvider
              isPreview={Boolean(props.isPreview)}
            >
              <Widget
                {...props}
                refreshTick={widgetRefreshTick}
                isEditMode={props.isEditMode}
                isSelected={props.isSelected}
                component={component}
              />
            </DashboardWidgetPreviewProvider>
          </DashboardWidgetRoomProvider>
        </DashboardWidgetIdContext.Provider>
      </ContainedErrorBoundary>
    );
  };

  return (
    <div
      ref={setBoxElement}
      className={className}
      style={{
        boxShadow: cardShadow,
        transform: isMoving ? "scale(1.015)" : undefined,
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
            ? `${EDITED_WIDGET_TOP_PADDING_IN_PX}px ${sidePaddingInPx}px ${WIDGET_PADDING_IN_PX}px`
            : isBorderlessHeading
              ? "2px 4px"
              : `${WIDGET_PADDING_IN_PX}px ${sidePaddingInPx}px`,
        }}
      >
        {getWidgetContent()}
      </div>

      {getResizeHandles()}
    </div>
  );
};

export default DashboardBaseComponentElement;
