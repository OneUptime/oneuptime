import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import DashboardResourceScopeNotice from "./DashboardResourceScopeNotice";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import useDashboardRefresh, {
  DashboardRefresh,
} from "Common/UI/Utils/UseDashboardRefresh";
import DashboardToolbar, {
  DASHBOARD_EXIT_FULL_SCREEN_BUTTON_TEST_ID,
  DASHBOARD_FULL_SCREEN_BUTTON_TEST_ID,
} from "./Toolbar/DashboardToolbar";
import { useUnsavedChanges } from "Common/UI/Utils/NewVersion/UnsavedChanges";
import useLeaveGuard, { LeavePrompt } from "Common/UI/Utils/UseLeaveGuard";
import LeaveWithoutSavingQuestion from "../UnsavedChanges/LeaveWithoutSavingQuestion";
import { getDashboardViewConfigSignature } from "Common/Utils/Dashboard/DashboardViewConfigSignature";
import DashboardCanvas, { getDashboardWidgetBoxId } from "./Canvas/Index";
import BlankCanvasStarterWidgets from "./Canvas/BlankCanvasStarterWidgets";
import { getWidgetTypeBadgeText } from "./Toolbar/WidgetCatalog";
import { getDashboardLinkWidgetIdFromSearch } from "Common/Utils/Dashboard/DashboardWidgetLink";
import {
  DASHBOARD_LINKED_WIDGET_MISSING,
  DASHBOARD_LINKED_WIDGET_MISSING_TEST_ID,
} from "Common/UI/Utils/DashboardWidgetLanding";
import DashboardMode from "Common/Types/Dashboard/DashboardMode";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import DashboardViewConfig, {
  AutoRefreshInterval,
  DashboardVersionSnapshot,
  getAutoRefreshIntervalInMs,
} from "Common/Types/Dashboard/DashboardViewConfig";
import {
  DashboardRowHeight,
  getDashboardRowHeight,
} from "Common/Types/Dashboard/DashboardRowHeight";
import TimeRange from "Common/Types/Time/TimeRange";
import { ObjectType, JSONValue } from "Common/Types/JSON";
import { getTemplateConfig } from "Common/Types/Dashboard/DashboardTemplates";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardChartComponent";
import DashboardValueComponentUtil from "Common/Utils/Dashboard/Components/DashboardValueComponent";
import DashboardTextComponentUtil from "Common/Utils/Dashboard/Components/DashboardTextComponent";
import DashboardClockComponentUtil from "Common/Utils/Dashboard/Components/DashboardClockComponent";
import DashboardTableComponentUtil from "Common/Utils/Dashboard/Components/DashboardTableComponent";
import DashboardGaugeComponentUtil from "Common/Utils/Dashboard/Components/DashboardGaugeComponent";
import DashboardDataSourceChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceChartComponent";
import DashboardDataSourceValueComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceValueComponent";
import DashboardDataSourceGaugeComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceGaugeComponent";
import DashboardDataSourceTableComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceTableComponent";
import DashboardLogStreamComponentUtil from "Common/Utils/Dashboard/Components/DashboardLogStreamComponent";
import DashboardLogChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardLogChartComponent";
import DashboardSecurityEventsListComponentUtil from "Common/Utils/Dashboard/Components/DashboardSecurityEventsListComponent";
import DashboardSecurityEventsFlowComponentUtil from "Common/Utils/Dashboard/Components/DashboardSecurityEventsFlowComponent";
import DashboardProductAnalyticsFunnelComponentUtil from "Common/Utils/Dashboard/Components/DashboardProductAnalyticsFunnelComponent";
import DashboardCloudCostComponentUtil from "Common/Utils/Dashboard/Components/DashboardCloudCostComponent";
import DashboardProductAnalyticsRetentionComponentUtil from "Common/Utils/Dashboard/Components/DashboardProductAnalyticsRetentionComponent";
import DashboardTraceListComponentUtil from "Common/Utils/Dashboard/Components/DashboardTraceListComponent";
import DashboardTraceChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardTraceChartComponent";
import DashboardTraceTableComponentUtil from "Common/Utils/Dashboard/Components/DashboardTraceTableComponent";
import DashboardIncidentListComponentUtil from "Common/Utils/Dashboard/Components/DashboardIncidentListComponent";
import DashboardAlertListComponentUtil from "Common/Utils/Dashboard/Components/DashboardAlertListComponent";
import DashboardMonitorListComponentUtil from "Common/Utils/Dashboard/Components/DashboardMonitorListComponent";
import DashboardSloComponentUtil from "Common/Utils/Dashboard/Components/DashboardSloComponent";
import DashboardSloListComponentUtil from "Common/Utils/Dashboard/Components/DashboardSloListComponent";
import DashboardKubernetesPodListComponentUtil from "Common/Utils/Dashboard/Components/DashboardKubernetesPodListComponent";
import DashboardKubernetesNodeListComponentUtil from "Common/Utils/Dashboard/Components/DashboardKubernetesNodeListComponent";
import DashboardKubernetesNamespaceListComponentUtil from "Common/Utils/Dashboard/Components/DashboardKubernetesNamespaceListComponent";
import DashboardKubernetesDeploymentListComponentUtil from "Common/Utils/Dashboard/Components/DashboardKubernetesDeploymentListComponent";
import DashboardKubernetesStatefulSetListComponentUtil from "Common/Utils/Dashboard/Components/DashboardKubernetesStatefulSetListComponent";
import DashboardKubernetesDaemonSetListComponentUtil from "Common/Utils/Dashboard/Components/DashboardKubernetesDaemonSetListComponent";
import DashboardKubernetesJobListComponentUtil from "Common/Utils/Dashboard/Components/DashboardKubernetesJobListComponent";
import DashboardKubernetesCronJobListComponentUtil from "Common/Utils/Dashboard/Components/DashboardKubernetesCronJobListComponent";
import DashboardDockerHostListComponentUtil from "Common/Utils/Dashboard/Components/DashboardDockerHostListComponent";
import DashboardDockerContainerListComponentUtil from "Common/Utils/Dashboard/Components/DashboardDockerContainerListComponent";
import DashboardDockerImageListComponentUtil from "Common/Utils/Dashboard/Components/DashboardDockerImageListComponent";
import DashboardDockerNetworkListComponentUtil from "Common/Utils/Dashboard/Components/DashboardDockerNetworkListComponent";
import DashboardDockerVolumeListComponentUtil from "Common/Utils/Dashboard/Components/DashboardDockerVolumeListComponent";
import DashboardPodmanHostListComponentUtil from "Common/Utils/Dashboard/Components/DashboardPodmanHostListComponent";
import DashboardPodmanContainerListComponentUtil from "Common/Utils/Dashboard/Components/DashboardPodmanContainerListComponent";
import DashboardPodmanImageListComponentUtil from "Common/Utils/Dashboard/Components/DashboardPodmanImageListComponent";
import DashboardPodmanNetworkListComponentUtil from "Common/Utils/Dashboard/Components/DashboardPodmanNetworkListComponent";
import DashboardPodmanVolumeListComponentUtil from "Common/Utils/Dashboard/Components/DashboardPodmanVolumeListComponent";
import DashboardHostListComponentUtil from "Common/Utils/Dashboard/Components/DashboardHostListComponent";
import DashboardProxmoxNodeListComponentUtil from "Common/Utils/Dashboard/Components/DashboardProxmoxNodeListComponent";
import DashboardProxmoxGuestListComponentUtil from "Common/Utils/Dashboard/Components/DashboardProxmoxGuestListComponent";
import DashboardVMwareHostListComponentUtil from "Common/Utils/Dashboard/Components/DashboardVMwareHostListComponent";
import DashboardVMwareVirtualMachineListComponentUtil from "Common/Utils/Dashboard/Components/DashboardVMwareVirtualMachineListComponent";
import DashboardXcpNgHostListComponentUtil from "Common/Utils/Dashboard/Components/DashboardXcpNgHostListComponent";
import DashboardXcpNgVmListComponentUtil from "Common/Utils/Dashboard/Components/DashboardXcpNgVmListComponent";
import DashboardDockerSwarmNodeListComponentUtil from "Common/Utils/Dashboard/Components/DashboardDockerSwarmNodeListComponent";
import DashboardDockerSwarmServiceListComponentUtil from "Common/Utils/Dashboard/Components/DashboardDockerSwarmServiceListComponent";
import DashboardCephOsdListComponentUtil from "Common/Utils/Dashboard/Components/DashboardCephOsdListComponent";
import DashboardCephPoolListComponentUtil from "Common/Utils/Dashboard/Components/DashboardCephPoolListComponent";
import DashboardStorageArrayVolumeListComponentUtil from "Common/Utils/Dashboard/Components/DashboardStorageArrayVolumeListComponent";
import DashboardStorageArrayHardwareListComponentUtil from "Common/Utils/Dashboard/Components/DashboardStorageArrayHardwareListComponent";
import DashboardNetworkMapComponentUtil from "Common/Utils/Dashboard/Components/DashboardNetworkMapComponent";
import DashboardHtmlComponentUtil from "Common/Utils/Dashboard/Components/DashboardHtmlComponent";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import Toast, { CHANGES_SAVED } from "Common/UI/Utils/Toast";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import DashboardViewConfigUtil from "Common/Utils/Dashboard/DashboardViewConfig";
import StoredDashboardViewConfig from "Common/Utils/Dashboard/StoredDashboardViewConfig";
import DefaultDashboardSize from "Common/Types/Dashboard/DashboardSize";
import { PromiseVoidFunction, VoidFunction } from "Common/Types/FunctionTypes";
import JSONFunctions from "Common/Types/JSONFunctions";
import MetricUtil from "../Metrics/Utils/Metrics";
import ProjectUtil from "Common/UI/Utils/Project";
import MetricTypeSearch, {
  useMetricTypesHeldIn,
} from "../Metrics/Utils/MetricTypeSearch";
import { getPublicDashboardContext } from "./Utils/PublicDashboardContext";
import RangeStartAndEndDateTime from "Common/Types/Time/RangeStartAndEndDateTime";
import { DashboardTimeRangeZoom } from "Common/UI/Utils/UseDashboardTimeRangeZoom";
import useDashboardViewerSettings, {
  DashboardViewerSettings,
} from "Common/UI/Utils/UseDashboardViewerSettings";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import DashboardVariable, {
  DashboardVariableOption,
  DashboardVariableType,
} from "Common/Types/Dashboard/DashboardVariable";
import DashboardVariableUrlState from "Common/Utils/Dashboard/VariableUrlState";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { useRecordGateOptions } from "Common/UI/Utils/PrivateRecordScope";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import IconProp from "Common/Types/Icon/IconProp";
import DashboardTemplatePicker from "./DashboardTemplatePicker";
import {
  DASHBOARD_TEMPLATE_PICKER_RULES,
  DashboardPickerTemplate,
  DashboardTemplatePickerState,
  INITIAL_DASHBOARD_TEMPLATE_PICKER_STATE,
} from "../../Utils/Dashboard/DashboardTemplatePickerUtil";
import { PAGE_DOCK_END_CLASS_NAME } from "Common/UI/Utils/PageDock";
import useDashboardFullScreen, {
  DashboardFullScreen,
} from "./Utils/UseDashboardFullScreen";
import DashboardSaveConflictModal from "./DashboardSaveConflictModal";
import DashboardVersionHistoryPanel from "./DashboardVersionHistoryPanel";
import {
  DashboardEditHistoryState,
  DashboardSaveConflict,
  DashboardSaveConflictError,
  appendDashboardVersionSnapshot,
  canRedoDashboardEditHistory,
  canUndoDashboardEditHistory,
  createDashboardEditHistory,
  isDashboardSaveConflictError,
  pushDashboardEditHistory,
  redoDashboardEditHistory,
  restoreDashboardVersionSnapshot,
  toTimestampMs,
  undoDashboardEditHistory,
} from "./Utils/DashboardEditHistory";
import {
  DashboardHistoryShortcutAction,
  getDashboardHistoryShortcutAction,
} from "./Utils/DashboardHistoryShortcuts";

// The dashboard's own box: the page's column, or the whole window while it is full screen.
export const DASHBOARD_VIEW_TEST_ID: string = "dashboard-view";

/*
 * Full screen (issue #10409): over the whole window, above the Dashboard's
 * header and menus (z-40, below the menus and dialogs drawn over it),
 * stopping short of Ask AI docked at the end of the window, and scrolling
 * by itself while the page behind it stays still. Below md, where the
 * toolbar and the board meet the page's edges, it keeps them off the
 * window's.
 */
export const DASHBOARD_FULL_SCREEN_VIEW_CLASS_NAME: string = `fixed inset-0 ${PAGE_DOCK_END_CLASS_NAME} z-40 overflow-y-auto overscroll-contain max-md:px-3 focus:outline-none`;

export interface ComponentProps {
  dashboardId: ObjectID;
  /*
   * Opens the dashboard's Sharing page from the toolbar's ⋯ menu (Share).
   * The page that shows the dashboard knows where that is.
   */
  onShareClick?: (() => void) | undefined;
  /*
   * Whether the dashboard is shown full screen (issue #10409): alone, over
   * the whole window, as its address names it (?view=full-screen). The page
   * keeps it in the address and is told of a change (onFullScreenChange).
   * Left out, the board keeps it to itself, and its address says nothing.
   */
  isFullScreen?: boolean | undefined;
  onFullScreenChange?: ((isFullScreen: boolean) => void) | undefined;
  /*
   * The toolbar's ⋯ -> Open in New Tab: this dashboard, full screen, in a
   * tab of its own. Left out, the menu has no Open in New Tab.
   */
  onOpenInNewTab?: (() => void) | undefined;
  /*
   * The dashboard as one turn of a playlist on a screen (issue #5235,
   * Components/Dashboard/Playlist/PlaylistPlayer): the board alone, read
   * only, on the dashboard's own default time range, auto-refresh and
   * variables. No toolbar - the player's bar names the dashboard - no way
   * into edit mode, and nothing read from or written to the page's address
   * or the viewer's remembered picks: the address is the playlist's, and
   * the dashboards it shows share it.
   */
  isPlayback?: boolean | undefined;
}

type SaveDashboardViewConfigFunction = (
  configToSave: DashboardViewConfig,
  options?: {
    forceOverwrite?: boolean | undefined;
    conflictTheirs?: DashboardViewConfig | undefined;
  },
) => Promise<void>;

/*
 * Session/project cache for the full MetricType catalog (#11751).
 *
 * View mode fetches only the MetricType rows actually charted on the
 * dashboard (`MetricTypeSearch.readByNames(chartedNames)`). The full
 * LIMIT_PER_PROJECT catalog is lazy-loaded only when entering Edit mode and
 * reused across edits within the same project for the session.
 */
const fullMetricTypeCatalogByProject: Map<
  string,
  Array<MetricType>
> = new Map();

export function clearDashboardMetricTypeCatalogCache(): void {
  fullMetricTypeCatalogByProject.clear();
}

const getMetricTypeCatalogCacheKey: () => string = (): string => {
  return ProjectUtil.getCurrentProjectId()?.toString() || "__default__";
};

function createDefaultDashboardComponent(
  componentType: DashboardComponentType,
): DashboardBaseComponent {
  switch (componentType) {
    case DashboardComponentType.Chart:
      return DashboardChartComponentUtil.getDefaultComponent();
    case DashboardComponentType.Value:
      return DashboardValueComponentUtil.getDefaultComponent();
    case DashboardComponentType.Text:
      return DashboardTextComponentUtil.getDefaultComponent();
    case DashboardComponentType.Clock:
      return DashboardClockComponentUtil.getDefaultComponent();
    case DashboardComponentType.Table:
      return DashboardTableComponentUtil.getDefaultComponent();
    case DashboardComponentType.Gauge:
      return DashboardGaugeComponentUtil.getDefaultComponent();
    case DashboardComponentType.DataSourceChart:
      return DashboardDataSourceChartComponentUtil.getDefaultComponent();
    case DashboardComponentType.DataSourceValue:
      return DashboardDataSourceValueComponentUtil.getDefaultComponent();
    case DashboardComponentType.DataSourceGauge:
      return DashboardDataSourceGaugeComponentUtil.getDefaultComponent();
    case DashboardComponentType.DataSourceTable:
      return DashboardDataSourceTableComponentUtil.getDefaultComponent();
    case DashboardComponentType.LogStream:
      return DashboardLogStreamComponentUtil.getDefaultComponent();
    case DashboardComponentType.LogChart:
      return DashboardLogChartComponentUtil.getDefaultComponent();
    case DashboardComponentType.SecurityEventsList:
      return DashboardSecurityEventsListComponentUtil.getDefaultComponent();
    case DashboardComponentType.SecurityEventsFlow:
      return DashboardSecurityEventsFlowComponentUtil.getDefaultComponent();
    case DashboardComponentType.CloudCost:
      return DashboardCloudCostComponentUtil.getDefaultComponent();
    case DashboardComponentType.ProductAnalyticsFunnel:
      return DashboardProductAnalyticsFunnelComponentUtil.getDefaultComponent();
    case DashboardComponentType.ProductAnalyticsRetention:
      return DashboardProductAnalyticsRetentionComponentUtil.getDefaultComponent();
    case DashboardComponentType.TraceList:
      return DashboardTraceListComponentUtil.getDefaultComponent();
    case DashboardComponentType.TraceChart:
      return DashboardTraceChartComponentUtil.getDefaultComponent();
    case DashboardComponentType.TraceTable:
      return DashboardTraceTableComponentUtil.getDefaultComponent();
    case DashboardComponentType.IncidentList:
      return DashboardIncidentListComponentUtil.getDefaultComponent();
    case DashboardComponentType.AlertList:
      return DashboardAlertListComponentUtil.getDefaultComponent();
    case DashboardComponentType.MonitorList:
      return DashboardMonitorListComponentUtil.getDefaultComponent();
    case DashboardComponentType.Slo:
      return DashboardSloComponentUtil.getDefaultComponent();
    case DashboardComponentType.SloList:
      return DashboardSloListComponentUtil.getDefaultComponent();
    case DashboardComponentType.KubernetesPodList:
      return DashboardKubernetesPodListComponentUtil.getDefaultComponent();
    case DashboardComponentType.KubernetesNodeList:
      return DashboardKubernetesNodeListComponentUtil.getDefaultComponent();
    case DashboardComponentType.KubernetesNamespaceList:
      return DashboardKubernetesNamespaceListComponentUtil.getDefaultComponent();
    case DashboardComponentType.KubernetesDeploymentList:
      return DashboardKubernetesDeploymentListComponentUtil.getDefaultComponent();
    case DashboardComponentType.KubernetesStatefulSetList:
      return DashboardKubernetesStatefulSetListComponentUtil.getDefaultComponent();
    case DashboardComponentType.KubernetesDaemonSetList:
      return DashboardKubernetesDaemonSetListComponentUtil.getDefaultComponent();
    case DashboardComponentType.KubernetesJobList:
      return DashboardKubernetesJobListComponentUtil.getDefaultComponent();
    case DashboardComponentType.KubernetesCronJobList:
      return DashboardKubernetesCronJobListComponentUtil.getDefaultComponent();
    case DashboardComponentType.DockerHostList:
      return DashboardDockerHostListComponentUtil.getDefaultComponent();
    case DashboardComponentType.DockerContainerList:
      return DashboardDockerContainerListComponentUtil.getDefaultComponent();
    case DashboardComponentType.DockerImageList:
      return DashboardDockerImageListComponentUtil.getDefaultComponent();
    case DashboardComponentType.DockerNetworkList:
      return DashboardDockerNetworkListComponentUtil.getDefaultComponent();
    case DashboardComponentType.DockerVolumeList:
      return DashboardDockerVolumeListComponentUtil.getDefaultComponent();
    case DashboardComponentType.PodmanHostList:
      return DashboardPodmanHostListComponentUtil.getDefaultComponent();
    case DashboardComponentType.PodmanContainerList:
      return DashboardPodmanContainerListComponentUtil.getDefaultComponent();
    case DashboardComponentType.PodmanImageList:
      return DashboardPodmanImageListComponentUtil.getDefaultComponent();
    case DashboardComponentType.PodmanNetworkList:
      return DashboardPodmanNetworkListComponentUtil.getDefaultComponent();
    case DashboardComponentType.PodmanVolumeList:
      return DashboardPodmanVolumeListComponentUtil.getDefaultComponent();
    case DashboardComponentType.HostList:
      return DashboardHostListComponentUtil.getDefaultComponent();
    case DashboardComponentType.ProxmoxNodeList:
      return DashboardProxmoxNodeListComponentUtil.getDefaultComponent();
    case DashboardComponentType.ProxmoxGuestList:
      return DashboardProxmoxGuestListComponentUtil.getDefaultComponent();
    case DashboardComponentType.VMwareHostList:
      return DashboardVMwareHostListComponentUtil.getDefaultComponent();
    case DashboardComponentType.VMwareVirtualMachineList:
      return DashboardVMwareVirtualMachineListComponentUtil.getDefaultComponent();
    case DashboardComponentType.XcpNgHostList:
      return DashboardXcpNgHostListComponentUtil.getDefaultComponent();
    case DashboardComponentType.XcpNgVmList:
      return DashboardXcpNgVmListComponentUtil.getDefaultComponent();
    case DashboardComponentType.DockerSwarmNodeList:
      return DashboardDockerSwarmNodeListComponentUtil.getDefaultComponent();
    case DashboardComponentType.DockerSwarmServiceList:
      return DashboardDockerSwarmServiceListComponentUtil.getDefaultComponent();
    case DashboardComponentType.CephOsdList:
      return DashboardCephOsdListComponentUtil.getDefaultComponent();
    case DashboardComponentType.CephPoolList:
      return DashboardCephPoolListComponentUtil.getDefaultComponent();
    case DashboardComponentType.StorageArrayVolumeList:
      return DashboardStorageArrayVolumeListComponentUtil.getDefaultComponent();
    case DashboardComponentType.StorageArrayHardwareList:
      return DashboardStorageArrayHardwareListComponentUtil.getDefaultComponent();
    case DashboardComponentType.NetworkMap:
      return DashboardNetworkMapComponentUtil.getDefaultComponent();
    case DashboardComponentType.Html:
      return DashboardHtmlComponentUtil.getDefaultComponent();
    default:
      throw new BadDataException(`Unknown component type: ${componentType}`);
  }
}

const DashboardViewer: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [dashboardMode, setDashboardMode] = useState<DashboardMode>(
    DashboardMode.View,
  );

  /*
   * The Add Widget dialog, opened by the toolbar's Add Widget while editing
   * or by the empty board's own (startWithFirstWidget, below).
   */
  const [isAddWidgetModalOpen, setIsAddWidgetModalOpen] =
    useState<boolean>(false);
  const [isTemplatePickerOpen, setIsTemplatePickerOpen] =
    useState<boolean>(false);
  const [templatePickerState, setTemplatePickerState] =
    useState<DashboardTemplatePickerState>(
      INITIAL_DASHBOARD_TEMPLATE_PICKER_STATE,
    );

  /*
   * The board's time range and auto-refresh as this viewer has them, shared
   * with the public dashboard (issue #5080): a link's, else their own pick
   * that their browser remembers for this dashboard, else the dashboard's
   * defaults (applied as its config loads), else the past hour with no
   * auto-refresh. Inside it, the board's one time range plus the undo that
   * makes drag-to-zoom on a panel reversible: a drag-selection on any
   * time-series widget retimes every widget; a double-click on one puts them
   * all back.
   */
  const isPlayback: boolean = Boolean(props.isPlayback);

  const viewerSettings: DashboardViewerSettings = useDashboardViewerSettings({
    dashboardId: props.dashboardId.toString(),
    savedDefaultsOnly: isPlayback,
  });
  const timeRangeZoom: DashboardTimeRangeZoom = viewerSettings.timeRangeZoom;
  const startAndEndDate: RangeStartAndEndDateTime =
    timeRangeZoom.startAndEndDate;
  const autoRefreshInterval: AutoRefreshInterval =
    viewerSettings.autoRefreshInterval;

  const [isSaving, setIsSaving] = useState<boolean>(false);

  /*
   * A save that was refused, kept apart from the page-level `error`. That one
   * replaces the whole board with a bare message; on a failed save it took
   * every unsaved widget the user had just placed with it.
   */
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saveConflict, setSaveConflict] =
    useState<DashboardSaveConflict | null>(null);
  const [isVersionHistoryOpen, setIsVersionHistoryOpen] =
    useState<boolean>(false);

  const loadedUpdatedAtRef: React.MutableRefObject<number | null> = useRef<
    number | null
  >(null);
  const editStartConfigRef: React.MutableRefObject<DashboardViewConfig | null> =
    useRef<DashboardViewConfig | null>(null);
  const skipHistoryRecordRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  /*
   * Whether this user may write to the dashboard at all.
   *
   * The board is a bespoke screen: it does not go through ModelTable or
   * ModelForm, so none of the generic gates ever ran over it. Every reader -
   * including a project-wide `Viewer`, whose whole definition is "read-only
   * access across all project resources" - was offered Edit, Add Widget,
   * Variables and Save Changes, could rearrange the whole board, and only
   * found out at Save that the API had never been going to accept it
   * (github.com/OneUptime/oneuptime/issues/3550). The write is refused by
   * TablePermission either way; what was broken is that the UI never said so,
   * and the work was lost when it finally did.
   */
  /*
   * On the dashboard's page, what its labels leave the reader (#11259): a
   * role limited to some labels edits only the dashboards carrying one.
   */
  const dashboardOptions: PermissionGateOptions | undefined =
    useRecordGateOptions(new Dashboard(), props.dashboardId);

  const editGate: PermissionGateResult = useMemo(() => {
    return PermissionGate.check(
      new Dashboard(),
      ModelAction.Update,
      dashboardOptions,
    );
  }, [dashboardOptions]);

  // A playlist's turn is read only, whoever watches it.
  const canEditDashboard: boolean = editGate.isAllowed && !isPlayback;

  // Auto-refresh state: the interval itself is the viewer settings'.
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [dashboardVariables, setDashboardVariables] = useState<
    Array<DashboardVariable>
  >([]);

  /*
   * The board's refresh count, and its refreshes: each one settles once the
   * reads it sent have all answered, and the auto-refresh sends nothing
   * while the last one's are still on their way back (UseDashboardRefresh,
   * #12438). Each refresh shows a brief indicator.
   */
  const showRefreshing: () => void = useCallback((): void => {
    setIsRefreshing(true);
    setTimeout(() => {
      setIsRefreshing(false);
    }, 500);
  }, []);

  const dashboardRefresh: DashboardRefresh = useDashboardRefresh({
    onRefresh: showRefreshing,
  });
  const refreshTick: number = dashboardRefresh.refreshTick;

  // ref for dashboard div.

  const dashboardViewRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  /*
   * Full screen (issue #10409): what the page's address names, or the
   * board's own while no page keeps it. A playlist's turn never is: the
   * player is over the whole window already.
   */
  const [ownIsFullScreen, setOwnIsFullScreen] = useState<boolean>(false);

  const fullScreen: DashboardFullScreen = useDashboardFullScreen({
    isFullScreen:
      !isPlayback &&
      (props.isFullScreen !== undefined ? props.isFullScreen : ownIsFullScreen),
    onFullScreenChange: (isFullScreen: boolean): void => {
      setOwnIsFullScreen(isFullScreen);
      props.onFullScreenChange?.(isFullScreen);
    },
    viewRef: dashboardViewRef,
    // Full Screen or Exit Full Screen, whichever the toolbar shows now.
    getToggle: (): HTMLElement | null => {
      return (
        dashboardViewRef.current?.querySelector<HTMLElement>(
          `[data-testid="${DASHBOARD_EXIT_FULL_SCREEN_BUTTON_TEST_ID}"], [data-testid="${DASHBOARD_FULL_SCREEN_BUTTON_TEST_ID}"]`,
        ) || null
      );
    },
  });

  const isFullScreen: boolean = fullScreen.isFullScreen;

  const [dashboardTotalWidth, setDashboardTotalWidth] = useState<number>(
    dashboardViewRef.current?.offsetWidth || 0,
  );

  const [telemetryAttributes, setTelemetryAttributes] = useState<string[]>([]);

  const [metricTypes, setMetricTypes] = useState<MetricType[]>([]);

  /*
   * The metrics the board charted as it was read: read by their names with
   * the list (#10691). Undefined until then.
   */
  const [namesReadWithList, setNamesReadWithList] = useState<
    Array<string> | undefined
  >(undefined);

  const loadScopedMetricsTypes: (
    boardRead: Promise<DashboardViewConfig | null>,
  ) => Promise<void> = async (
    boardRead: Promise<DashboardViewConfig | null>,
  ): Promise<void> => {
    const config: DashboardViewConfig | null = await boardRead.catch(() => {
      return null;
    });
    const chartedNames: Array<string> =
      MetricTypeSearch.getMetricNamesIn(config);

    if (getPublicDashboardContext()) {
      const {
        metricTypes: publicMetricTypes,
      }: { metricTypes: Array<MetricType> } =
        await MetricUtil.loadAllMetricsTypes({
          includeAttributes: false,
          metricNames: chartedNames,
        });
      setMetricTypes(publicMetricTypes);
      setNamesReadWithList(chartedNames);
      return;
    }

    const cacheKey: string = getMetricTypeCatalogCacheKey();
    const cachedCatalog: Array<MetricType> | undefined =
      fullMetricTypeCatalogByProject.get(cacheKey);

    if (cachedCatalog) {
      const knownNames: Set<string> = new Set(
        cachedCatalog.map((m: MetricType): string => {
          return m.name || "";
        }),
      );
      const missingNames: Array<string> = chartedNames.filter(
        (name: string): boolean => {
          return !knownNames.has(name);
        },
      );
      let resolved: Array<MetricType> = cachedCatalog;
      if (missingNames.length > 0) {
        try {
          const extra: Array<MetricType> =
            await MetricTypeSearch.readByNames(missingNames);
          resolved = MetricTypeSearch.merge(cachedCatalog, extra);
        } catch {
          // Keep cached catalog if targeted read fails.
        }
      }
      setMetricTypes(resolved);
      setNamesReadWithList(chartedNames);
      return;
    }

    if (chartedNames.length === 0) {
      setMetricTypes([]);
      setNamesReadWithList([]);
      return;
    }

    /*
     * View mode (#11751): fetch only the MetricType rows actually charted by
     * this dashboard instead of scanning LIMIT_PER_PROJECT (10,000) rows on
     * every dashboard open. The full catalog lazy-loads when entering Edit
     * mode.
     */
    try {
      const scopedMetricTypes: Array<MetricType> =
        await MetricTypeSearch.readByNames(chartedNames);
      setMetricTypes(scopedMetricTypes);
    } catch {
      setMetricTypes([]);
    }
    setNamesReadWithList(chartedNames);
  };

  const fullMetricTypesRequestedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const loadFullMetricTypeCatalogForEditMode: VoidFunction = useCallback(() => {
    if (getPublicDashboardContext()) {
      return;
    }

    const cacheKey: string = getMetricTypeCatalogCacheKey();
    const cached: Array<MetricType> | undefined =
      fullMetricTypeCatalogByProject.get(cacheKey);

    if (cached) {
      fullMetricTypesRequestedRef.current = true;
      setMetricTypes((current: Array<MetricType>): Array<MetricType> => {
        return MetricTypeSearch.merge(current, cached);
      });
      return;
    }

    if (fullMetricTypesRequestedRef.current) {
      return;
    }

    fullMetricTypesRequestedRef.current = true;

    MetricUtil.loadAllMetricsTypes({
      includeAttributes: false,
    })
      .then((result: { metricTypes: Array<MetricType> }) => {
        fullMetricTypeCatalogByProject.set(cacheKey, result.metricTypes);
        setMetricTypes((current: Array<MetricType>): Array<MetricType> => {
          return MetricTypeSearch.merge(current, result.metricTypes);
        });
      })
      .catch(() => {
        fullMetricTypesRequestedRef.current = false;
      });
  }, []);

  const telemetryAttributesRequestedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const loadTelemetryAttributesInBackground: VoidFunction = useCallback(() => {
    if (telemetryAttributesRequestedRef.current) {
      return;
    }
    telemetryAttributesRequestedRef.current = true;
    MetricUtil.getTelemetryAttributes()
      .then((attrs: Array<string>) => {
        setTelemetryAttributes(attrs);
      })
      .catch(() => {
        telemetryAttributesRequestedRef.current = false;
      });
  }, []);

  const [dashboardName, setDashboardName] = useState<string>("");
  const [dashboardDescription, setDashboardDescription] = useState<string>("");

  const handleResize: VoidFunction = (): void => {
    setDashboardTotalWidth(dashboardViewRef.current?.offsetWidth || 0);
  };

  /*
   * Takes the config to persist as an argument rather than reading the
   * `dashboardViewConfig` state, so what is written is exactly the board the
   * caller hands over - a setState is not visible to the closure that
   * scheduled it.
   *
   * Rejects when the write did not happen, with why - which the board says
   * above itself too - so the caller can keep the user in edit mode with
   * their work intact.
   */
  const saveDashboardViewConfig: SaveDashboardViewConfigFunction = async (
    configToSave: DashboardViewConfig,
    options?: {
      forceOverwrite?: boolean | undefined;
      conflictTheirs?: DashboardViewConfig | undefined;
    },
  ): Promise<void> => {
    /*
     * Belt and braces: edit mode is already gated, but nothing should be able
     * to reach the write path without the permission the write needs.
     */
    if (!canEditDashboard) {
      const reason: string =
        editGate.disabledReason ||
        PermissionGate.getMissingPermissionMessage(
          new Dashboard(),
          ModelAction.Update,
        );

      setSaveError(reason);
      throw new BadDataException(reason);
    }

    try {
      setIsSaving(true);
      setSaveError(null);

      /*
       * Optimistic concurrency check: verify whether someone else saved this
       * dashboard after we loaded it, so we never silently clobber a
       * teammate's edits.
       */
      if (!options?.forceOverwrite && loadedUpdatedAtRef.current !== null) {
        const latest: Dashboard | null = await ModelAPI.getItem({
          modelType: Dashboard,
          id: props.dashboardId,
          select: {
            updatedAt: true,
            dashboardViewConfig: true,
          },
        });

        const latestUpdatedAt: number | null = toTimestampMs(latest?.updatedAt);

        if (
          latest &&
          latestUpdatedAt !== null &&
          latestUpdatedAt !== loadedUpdatedAtRef.current
        ) {
          const latestConfig: DashboardViewConfig =
            StoredDashboardViewConfig.read(latest.dashboardViewConfig);

          if (
            getDashboardViewConfigSignature(latestConfig) !==
            getDashboardViewConfigSignature(configToSave)
          ) {
            setSaveConflict({
              base: editStartConfigRef.current || configToSave,
              theirs: latestConfig,
              theirsUpdatedAt: latestUpdatedAt,
              ours: configToSave,
            });
            setIsSaving(false);
            throw new DashboardSaveConflictError();
          }
        }
      }

      /*
       * Record a bounded version snapshot inside the existing JSONB config
       * (zero DB migrations). On a conflict overwrite, preserve the other
       * editor's saved version in history first so nothing is lost.
       */
      let baseForSnapshot: DashboardViewConfig = configToSave;
      if (options?.conflictTheirs) {
        const preservedTheirs: DashboardViewConfig =
          appendDashboardVersionSnapshot({
            previousConfig: editStartConfigRef.current,
            nextConfig: options.conflictTheirs,
            summary: "Saved by another editor",
          });
        baseForSnapshot = {
          ...configToSave,
          versionHistory: preservedTheirs.versionHistory,
        };
      }

      const configWithSnapshot: DashboardViewConfig =
        appendDashboardVersionSnapshot({
          previousConfig: options?.conflictTheirs || editStartConfigRef.current,
          nextConfig: baseForSnapshot,
        });

      await ModelAPI.updateById({
        modelType: Dashboard,
        id: props.dashboardId,
        data: {
          dashboardViewConfig: JSONFunctions.serializeValue(configWithSnapshot),
        },
      });

      skipHistoryRecordRef.current = true;
      setDashboardViewConfig(configWithSnapshot);
      editStartConfigRef.current = configWithSnapshot;
      setEditStartSignature(
        getDashboardViewConfigSignature(configWithSnapshot),
      );
      setSaveConflict(null);

      // Sync our local updatedAt baseline after a successful save.
      if (loadedUpdatedAtRef.current !== null) {
        try {
          const refreshed: Dashboard | null = await ModelAPI.getItem({
            modelType: Dashboard,
            id: props.dashboardId,
            select: {
              updatedAt: true,
            },
          });
          const refreshedUpdatedAt: number | null = toTimestampMs(
            refreshed?.updatedAt,
          );
          if (refreshedUpdatedAt !== null) {
            loadedUpdatedAtRef.current = refreshedUpdatedAt;
          }
        } catch {
          // Non-fatal: save already succeeded.
        }
      }
    } catch (err) {
      if (!isDashboardSaveConflictError(err)) {
        // A failed save leaves the board on screen, in edit mode, and says why.
        setSaveError(API.getFriendlyErrorMessage(err as Error));
      }
      setIsSaving(false);
      throw err;
    }

    setIsSaving(false);
  };

  useEffect(() => {
    setDashboardTotalWidth(dashboardViewRef.current?.offsetWidth || 0);

    window.addEventListener("resize", handleResize);

    return () => {
      window.removeEventListener("resize", handleResize);
    };
  }, []);

  const [selectedComponentId, setSelectedComponentId] =
    useState<ObjectID | null>(null);
  const [activeComponentId, setActiveComponentId] = useState<ObjectID | null>(
    null,
  );

  const [pendingScrollComponentId, setPendingScrollComponentId] =
    useState<ObjectID | null>(null);

  /*
   * The widget the link that opened the dashboard names (?widget=<id>,
   * #10084): a warning that names a widget, a chart just added. Read once,
   * as the page opens; the board lands on it once it is drawn. A
   * playlist's turn reads nothing from the address, which is the
   * playlist's.
   */
  const [linkedWidgetId] = useState<string>((): string => {
    return isPlayback
      ? ""
      : getDashboardLinkWidgetIdFromSearch(window.location.search);
  });

  // The board has no such widget: it opens at its top, and says why.
  const onLinkedWidgetMissing: () => void = useCallback((): void => {
    Toast.info(
      translator.translateText(DASHBOARD_LINKED_WIDGET_MISSING) ||
        DASHBOARD_LINKED_WIDGET_MISSING,
      { dataTestId: DASHBOARD_LINKED_WIDGET_MISSING_TEST_ID },
    );
  }, [translator]);

  const [dashboardViewConfig, setDashboardViewConfig] =
    useState<DashboardViewConfig>({
      _type: ObjectType.DashboardViewConfig,
      components: [],
      heightInDashboardUnits: DefaultDashboardSize.heightInDashboardUnits,
    });

  const [editHistory, setEditHistory] = useState<DashboardEditHistoryState>(
    () => {
      return createDashboardEditHistory({
        _type: ObjectType.DashboardViewConfig,
        components: [],
        heightInDashboardUnits: DefaultDashboardSize.heightInDashboardUnits,
      });
    },
  );

  /*
   * The board editing started from, as Save Changes would write it
   * (getDashboardViewConfigSignature): what the board is compared with to
   * know whether anything is unsaved. Set as edit mode opens; Save Changes
   * and Discard Changes both end edit mode, so after either nothing is.
   */
  const [editStartSignature, setEditStartSignature] = useState<string>("");

  const [error, setError] = useState<string | null>(null);
  /*
   * The board is read as it opens (loadPage, below), so it starts loading,
   * as a public dashboard does: its first frame is the loader. It started
   * not loading, and every dashboard's first frame was an empty board -
   * "No widgets yet", Add Widget - until the read began a moment later.
   */
  const [isLoading, setIsLoading] = useState<boolean>(true);

  /*
   * The metrics the board charts that the list does not have - a widget's
   * metric picked from a search since, past the project's first 10,000 by
   * name - read by their names as the board changes (#10691): their units
   * and kinds of counter. Those it charted as it was read came with the
   * list. A public dashboard's are read by its own route, by name.
   */
  useMetricTypesHeldIn({
    holder: dashboardViewConfig,
    known: metricTypes,
    asked: namesReadWithList,
    isEnabled: namesReadWithList !== undefined && !getPublicDashboardContext(),
    onRead: (found: Array<MetricType>): void => {
      setMetricTypes((current: Array<MetricType>): Array<MetricType> => {
        return MetricTypeSearch.merge(current, found);
      });
    },
  });

  // The board as it was read, or null when there is none to draw.
  const fetchDashboardViewConfig: () => Promise<DashboardViewConfig | null> =
    async (): Promise<DashboardViewConfig | null> => {
      const dashboard: Dashboard | null = await ModelAPI.getItem({
        modelType: Dashboard,
        id: props.dashboardId,
        select: {
          dashboardViewConfig: true,
          name: true,
          description: true,
          pageTitle: true,
          pageDescription: true,
          updatedAt: true,
        },
      });

      if (!dashboard) {
        setError("Dashboard not found");
        return null;
      }

      /*
       * Whatever shape the config was stored in - the API reference's
       * envelope, JSON text, no widget list, widgets without arguments - is
       * read into the one the board draws (issue #4571: the stored config
       * had no `components` and the board never opened).
       */
      const config: DashboardViewConfig = StoredDashboardViewConfig.read(
        dashboard.dashboardViewConfig,
      );

      loadedUpdatedAtRef.current = toTimestampMs(dashboard.updatedAt);
      editStartConfigRef.current = config;
      skipHistoryRecordRef.current = true;
      setDashboardViewConfig(config);
      setDashboardName(
        dashboard.pageTitle || dashboard.name || "Untitled Dashboard",
      );
      setDashboardDescription(
        dashboard.pageDescription || dashboard.description || "",
      );

      /*
       * The dashboard's own default time range and auto-refresh. They move
       * the board only for a viewer on the default: a link's or the
       * viewer's own pick stays, on load and on Discard Changes alike.
       */
      viewerSettings.applySavedDefaults(config);

      /*
       * Restore saved variables, with URL overrides applied so shared
       * links land with the same selection the sender had.
       *
       * This runs on load *and* on "Discard Changes", so it has to be a
       * full reconcile against the fetched config rather than a merge: a
       * config that saved no variables must clear the runtime list. Guard
       * this on `config.variables` and a variable that was added in edit
       * mode and then discarded keeps scoping every widget — and keeps
       * seeding the Variables modal — until the page is reloaded.
       */
      const savedVariables: Array<DashboardVariable> = config.variables || [];

      // A playlist's turn: the saved selection, and the address left alone.
      if (isPlayback) {
        setDashboardVariables(savedVariables);
        return config;
      }

      const urlSelections: ReturnType<
        typeof DashboardVariableUrlState.parseFromSearch
      > = DashboardVariableUrlState.parseFromSearch(window.location.search);
      const restoredVariables: Array<DashboardVariable> =
        DashboardVariableUrlState.applyUrlToVariables(
          savedVariables,
          urlSelections,
        );
      setDashboardVariables(restoredVariables);
      /*
       * Reconcile the URL to the restored set as well. Redefining a
       * variable in edit mode carries its selection onto the new
       * definition and rewrites `var-*` to match, so discarding has to
       * strip the params those discarded definitions left behind —
       * otherwise the link keeps naming variables that no longer exist.
       */
      DashboardVariableUrlState.writeToBrowserUrl(restoredVariables);

      return config;
    };

  const loadPage: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    setError(null);
    try {
      // Read the board, then load only the MetricTypes charted by it in view mode (#11751).
      const boardRead: Promise<DashboardViewConfig | null> =
        fetchDashboardViewConfig();

      await Promise.all([loadScopedMetricsTypes(boardRead), boardRead]);
    } catch (err) {
      setError(API.getFriendlyErrorMessage(err as Error));
    }

    setIsLoading(false);

    /*
     * Warm the autocomplete suggestion cache without blocking the render -
     * for an editor to come. A playlist's turn is never edited, and a wall
     * would ask for it with every dashboard it shows.
     */
    if (!isPlayback) {
      loadTelemetryAttributesInBackground();
    }
  };

  useEffect(() => {
    // Fetch the dashboard view config from the server
    loadPage().catch((err: Error) => {
      setError(API.getFriendlyErrorMessage(err as Error));
    });
  }, []);

  /*
   * Auto-refresh timer management. The interval starts no new refresh while
   * the promise of its last one is pending: a board whose reads take longer
   * than its interval skips a refresh instead of sending them all again on
   * top (#12438).
   */
  const autoRefreshIntervalMs: number | null =
    dashboardMode === DashboardMode.Edit
      ? null
      : getAutoRefreshIntervalInMs(autoRefreshInterval);

  useVisibilityAwareInterval(
    dashboardRefresh.autoRefresh,
    autoRefreshIntervalMs,
  );

  /*
   * `canEditDashboard` is ANDed in here rather than only at the point the
   * mode is set, so the canvas and the toolbar cannot disagree with the gate
   * even if the mode were somehow left over from a permission that has since
   * been revoked.
   */
  const isEditMode: boolean =
    dashboardMode === DashboardMode.Edit && canEditDashboard;

  /*
   * Whether the board being edited differs from the one editing started
   * from: a widget added, moved, resized, removed or set up differently, a
   * variable, a default. A board opened for editing and left as it was
   * holds nothing unsaved, and nothing asks before it is left (issue #7173).
   */
  const hasUnsavedChanges: boolean = useMemo(() => {
    if (!isEditMode) {
      return false;
    }

    return (
      getDashboardViewConfigSignature(dashboardViewConfig) !==
      editStartSignature
    );
  }, [isEditMode, dashboardViewConfig, editStartSignature]);

  /*
   * A dashboard with unsaved changes holds them until Save: nothing reloads
   * the page under them, a new version of OneUptime included.
   */
  useUnsavedChanges(hasUnsavedChanges);

  /*
   * And leaving it asks first (LeaveGuard): a side menu entry, a crumb, the
   * header, the browser's Back and Forward buttons, closing or reloading the
   * tab. Leaving it used to drop every unsaved widget without a word.
   */
  const leavePrompt: LeavePrompt = useLeaveGuard(hasUnsavedChanges);

  /*
   * Save Changes, from the toolbar or from the question leaving asks: the
   * board as it was edited, its defaults included - and only those. Save
   * Changes used to stamp whatever auto-refresh the editor had last picked
   * while viewing onto the dashboard, so an editor who had turned refresh
   * off for a while turned it off for every viewer with an unrelated save
   * (issue #5080). The defaults change only through the editing row
   * (onDashboardDefaultsChange).
   *
   * Edit mode ends only once the board is actually persisted: dropping
   * straight back to view mode meant a refused save looked exactly like a
   * successful one. A refused save rejects with why, and the board says it
   * above itself (saveError).
   */
  const saveChanges: PromiseVoidFunction = async (): Promise<void> => {
    const configToSave: DashboardViewConfig = dashboardViewConfig;

    await saveDashboardViewConfig(configToSave);

    setSelectedComponentId(null);
    setActiveComponentId(null);

    // An editor who changed a default sees it at once: their own pick of that setting gives way to it.
    viewerSettings.applySavedDefaults(configToSave, {
      followChangedDefaults: true,
    });
    setDashboardMode(DashboardMode.View);
  };

  useEffect(() => {
    handleResize();
    if (dashboardMode === DashboardMode.Edit) {
      loadTelemetryAttributesInBackground();
      loadFullMetricTypeCatalogForEditMode();
    }
  }, [
    dashboardMode,
    loadTelemetryAttributesInBackground,
    loadFullMetricTypeCatalogForEditMode,
  ]);

  // Once the board is drawn, the width of the page it is drawn on.
  useEffect(() => {
    if (!isLoading) {
      handleResize();
    }
  }, [isLoading]);

  useEffect(() => {
    if (!pendingScrollComponentId) {
      return undefined;
    }
    const id: string = getDashboardWidgetBoxId(
      pendingScrollComponentId.toString(),
    );
    const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
      const el: HTMLElement | null = document.getElementById(id);
      if (el) {
        el.scrollIntoView({ behavior: "smooth", block: "center" });
      }
      setPendingScrollComponentId(null);
    }, 100);
    return () => {
      clearTimeout(timer);
    };
  }, [pendingScrollComponentId]);

  const dashboardCanvasRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  /*
   * Stable references for the props handed to DashboardCanvas. Without
   * memoization, every refresh tick / state change in this component
   * (auto-refresh, drag, resize, save) emits a new `metrics` object and
   * fresh callbacks, defeating React.memo on every widget downstream
   * and causing all charts to re-render in lockstep.
   */
  const metricsBundle: {
    telemetryAttributes: Array<string>;
    metricTypes: Array<MetricType>;
  } = useMemo(() => {
    return {
      telemetryAttributes,
      metricTypes,
    };
  }, [telemetryAttributes, metricTypes]);

  const handleConfigChange: (newConfig: DashboardViewConfig) => void =
    useCallback((newConfig: DashboardViewConfig) => {
      setDashboardViewConfig(newConfig);
    }, []);

  const handleComponentSelected: (componentId: ObjectID) => void = useCallback(
    (componentId: ObjectID) => {
      setSelectedComponentId(componentId);
      setActiveComponentId(componentId);
    },
    [],
  );

  const handleComponentUnselected: () => void = useCallback(() => {
    setSelectedComponentId(null);
    setActiveComponentId(null);
  }, []);

  const handleSettingsClose: () => void = useCallback(() => {
    setSelectedComponentId(null);
  }, []);

  const handleComponentActivated: (componentId: ObjectID) => void = useCallback(
    (componentId: ObjectID) => {
      setActiveComponentId(componentId);
    },
    [],
  );

  /*
   * Edit mode, from the toolbar's Edit Dashboard or the empty board's Add
   * Widget. Readers get no editor: see `editGate` above.
   */
  const startEditing: () => void = (): void => {
    if (!canEditDashboard) {
      return;
    }
    setSaveError(null);
    setSaveConflict(null);
    /*
     * Editing drops any transient drag-zoom so the board starts cleanly on
     * its chosen range (and the editor can still change time ranges live
     * from the toolbar).
     */
    timeRangeZoom.resetZoom();
    /*
     * Heal any layout corruption (overlapping or out-of-bounds
     * widgets saved by older builds) before editing starts, so
     * every drag begins from a valid board.
     */
    const editStartConfig: DashboardViewConfig =
      DashboardViewConfigUtil.normalizeLayout(dashboardViewConfig);

    editStartConfigRef.current = editStartConfig;
    skipHistoryRecordRef.current = true;
    setEditHistory(createDashboardEditHistory(editStartConfig));
    setDashboardViewConfig(editStartConfig);
    /*
     * The healed board is where editing starts: healing it is no change of
     * the editor's, and leaving a board opened and left as it was asks
     * nothing.
     */
    setEditStartSignature(getDashboardViewConfigSignature(editStartConfig));
    setDashboardMode(DashboardMode.Edit);
  };

  /*
   * Record every distinct config edit onto the bounded undo/redo stack while
   * editing so accidental deletions, moves, or widget edits can be undone
   * immediately.
   */
  useEffect(() => {
    if (!isEditMode) {
      return;
    }

    if (skipHistoryRecordRef.current) {
      skipHistoryRecordRef.current = false;
      return;
    }

    setEditHistory((previous: DashboardEditHistoryState) => {
      return pushDashboardEditHistory(previous, dashboardViewConfig);
    });
  }, [dashboardViewConfig, isEditMode]);

  const syncVariablesFromConfig: (config: DashboardViewConfig) => void =
    useCallback((config: DashboardViewConfig): void => {
      const nextVariables: Array<DashboardVariable> = config.variables || [];
      setDashboardVariables((current: Array<DashboardVariable>) => {
        const currentById: Map<string, DashboardVariable> = new Map(
          current.map((v: DashboardVariable): [string, DashboardVariable] => {
            return [v.id, v];
          }),
        );
        return nextVariables.map((v: DashboardVariable): DashboardVariable => {
          const prior: DashboardVariable | undefined = currentById.get(v.id);
          return {
            ...v,
            selectedValue: prior?.selectedValue ?? v.selectedValue,
            selectedValues: prior?.selectedValues ?? v.selectedValues,
          };
        });
      });
    }, []);

  const canUndo: boolean =
    isEditMode && canUndoDashboardEditHistory(editHistory);
  const canRedo: boolean =
    isEditMode && canRedoDashboardEditHistory(editHistory);

  const handleUndo: () => void = useCallback((): void => {
    if (!isEditMode) {
      return;
    }

    setEditHistory((previous: DashboardEditHistoryState) => {
      if (!canUndoDashboardEditHistory(previous)) {
        return previous;
      }

      const undone: DashboardEditHistoryState =
        undoDashboardEditHistory(previous);
      skipHistoryRecordRef.current = true;
      setDashboardViewConfig(undone.present);
      syncVariablesFromConfig(undone.present);

      if (
        selectedComponentId &&
        !(undone.present.components || []).some(
          (component: DashboardBaseComponent): boolean => {
            return (
              component.componentId.toString() ===
              selectedComponentId.toString()
            );
          },
        )
      ) {
        setSelectedComponentId(null);
      }

      if (
        activeComponentId &&
        !(undone.present.components || []).some(
          (component: DashboardBaseComponent): boolean => {
            return (
              component.componentId.toString() === activeComponentId.toString()
            );
          },
        )
      ) {
        setActiveComponentId(null);
      }

      return undone;
    });
  }, [
    isEditMode,
    selectedComponentId,
    activeComponentId,
    syncVariablesFromConfig,
  ]);

  const handleRedo: () => void = useCallback((): void => {
    if (!isEditMode) {
      return;
    }

    setEditHistory((previous: DashboardEditHistoryState) => {
      if (!canRedoDashboardEditHistory(previous)) {
        return previous;
      }

      const redone: DashboardEditHistoryState =
        redoDashboardEditHistory(previous);
      skipHistoryRecordRef.current = true;
      setDashboardViewConfig(redone.present);
      syncVariablesFromConfig(redone.present);
      return redone;
    });
  }, [isEditMode, syncVariablesFromConfig]);

  const handleDuplicateComponent: (
    componentToDuplicate: DashboardBaseComponent,
  ) => void = useCallback(
    (componentToDuplicate: DashboardBaseComponent): void => {
      if (!isEditMode) {
        return;
      }

      const cloned: DashboardBaseComponent = JSONFunctions.deserializeValue(
        JSON.parse(
          JSON.stringify(
            JSONFunctions.serializeValue(
              componentToDuplicate as unknown as JSONValue,
            ),
          ),
        ) as JSONValue,
      ) as unknown as DashboardBaseComponent;

      const duplicatedComponent: DashboardBaseComponent = {
        ...cloned,
        componentId: ObjectID.generate(),
      };

      const updatedDashboardViewConfig: DashboardViewConfig =
        JSONFunctions.deserializeValue(
          DashboardViewConfigUtil.addComponentToDashboard({
            component: duplicatedComponent,
            dashboardViewConfig: dashboardViewConfig,
          }),
        ) as DashboardViewConfig;

      setDashboardViewConfig(updatedDashboardViewConfig);
      setActiveComponentId(duplicatedComponent.componentId);
      setPendingScrollComponentId(duplicatedComponent.componentId);
    },
    [isEditMode, dashboardViewConfig],
  );

  const handleDeleteComponent: (componentIdToDelete: ObjectID) => void =
    useCallback(
      (componentIdToDelete: ObjectID): void => {
        if (!isEditMode) {
          return;
        }

        const updatedComponents: Array<DashboardBaseComponent> = (
          dashboardViewConfig.components || []
        ).filter((component: DashboardBaseComponent): boolean => {
          return (
            component.componentId.toString() !== componentIdToDelete.toString()
          );
        });

        setDashboardViewConfig({
          ...dashboardViewConfig,
          components: [...updatedComponents],
        });

        if (
          selectedComponentId?.toString() === componentIdToDelete.toString()
        ) {
          setSelectedComponentId(null);
        }

        if (activeComponentId?.toString() === componentIdToDelete.toString()) {
          setActiveComponentId(null);
        }
      },
      [isEditMode, dashboardViewConfig, selectedComponentId, activeComponentId],
    );

  // Keyboard shortcuts while editing: Undo, Redo, Save, Duplicate, and Delete.
  useEffect(() => {
    if (!isEditMode) {
      return undefined;
    }

    const handleKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      const action: DashboardHistoryShortcutAction | null =
        getDashboardHistoryShortcutAction(event);

      if (action === "undo") {
        event.preventDefault();
        handleUndo();
      } else if (action === "redo") {
        event.preventDefault();
        handleRedo();
      } else if (action === "save") {
        if (hasUnsavedChanges && !isSaving) {
          event.preventDefault();
          saveChanges()
            .then(() => {
              Toast.success(
                translator.translateText(CHANGES_SAVED) || CHANGES_SAVED,
              );
            })
            .catch((err: Error) => {
              if (!isDashboardSaveConflictError(err)) {
                setSaveError(API.getFriendlyErrorMessage(err));
              }
            });
        }
      } else if (action === "duplicate") {
        const targetId: ObjectID | null =
          selectedComponentId || activeComponentId;

        if (!targetId) {
          return;
        }

        const targetWidget: DashboardBaseComponent | undefined = (
          dashboardViewConfig.components || []
        ).find((component: DashboardBaseComponent): boolean => {
          return component.componentId.toString() === targetId.toString();
        });

        if (targetWidget) {
          event.preventDefault();
          handleDuplicateComponent(targetWidget);
        }
      } else if (action === "delete") {
        const targetId: ObjectID | null =
          selectedComponentId || activeComponentId;

        if (!targetId) {
          return;
        }

        const exists: boolean = (dashboardViewConfig.components || []).some(
          (component: DashboardBaseComponent): boolean => {
            return component.componentId.toString() === targetId.toString();
          },
        );

        if (exists) {
          event.preventDefault();
          handleDeleteComponent(targetId);
        }
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [
    isEditMode,
    hasUnsavedChanges,
    isSaving,
    selectedComponentId,
    activeComponentId,
    dashboardViewConfig,
    handleUndo,
    handleRedo,
    handleDuplicateComponent,
    handleDeleteComponent,
    saveChanges,
    translator,
  ]);

  const handleRestoreSnapshot: (snapshot: DashboardVersionSnapshot) => void = (
    snapshot: DashboardVersionSnapshot,
  ): void => {
    if (!canEditDashboard) {
      return;
    }

    const restored: DashboardViewConfig = restoreDashboardVersionSnapshot(
      dashboardViewConfig,
      snapshot,
    );

    if (!isEditMode) {
      const editStartConfig: DashboardViewConfig =
        DashboardViewConfigUtil.normalizeLayout(dashboardViewConfig);
      editStartConfigRef.current = editStartConfig;
      setEditStartSignature(getDashboardViewConfigSignature(editStartConfig));
      setEditHistory(
        pushDashboardEditHistory(
          createDashboardEditHistory(editStartConfig),
          restored,
        ),
      );
      skipHistoryRecordRef.current = true;
      setDashboardViewConfig(restored);
      setDashboardMode(DashboardMode.Edit);
    } else {
      setDashboardViewConfig(restored);
    }

    syncVariablesFromConfig(restored);
    setSelectedComponentId(null);
    Toast.info(
      translator.translateText(
        "Version restored into edit mode. Click Save Changes to publish.",
      ) || "Version restored into edit mode. Click Save Changes to publish.",
    );
  };

  /*
   * The empty board's Add Widget: a dashboard made from Blank Dashboard
   * opens empty (Pages/Dashboards), and its next step is its first widget -
   * so this goes straight to edit mode with the widget catalog open. Only
   * someone who may edit gets the button (the canvas is handed no handler
   * otherwise).
   */
  const startWithFirstWidget: () => void = (): void => {
    if (!canEditDashboard) {
      return;
    }
    startEditing();
    setIsAddWidgetModalOpen(true);
  };

  /*
   * One-click starter widget on the empty board: enters edit mode if
   * needed, drops the chosen widget onto the board, and opens its settings.
   */
  const startWithStarterWidget: (
    componentType: DashboardComponentType,
  ) => void = (componentType: DashboardComponentType): void => {
    if (!canEditDashboard) {
      return;
    }

    const newComponent: DashboardBaseComponent =
      createDefaultDashboardComponent(componentType);

    if (!isEditMode) {
      setSaveError(null);
      setSaveConflict(null);
      timeRangeZoom.resetZoom();

      const editStartConfig: DashboardViewConfig =
        DashboardViewConfigUtil.normalizeLayout(dashboardViewConfig);
      const nextConfig: DashboardViewConfig = JSONFunctions.deserializeValue(
        DashboardViewConfigUtil.addComponentToDashboard({
          component: newComponent,
          dashboardViewConfig: editStartConfig,
        }),
      ) as DashboardViewConfig;

      editStartConfigRef.current = editStartConfig;
      setEditStartSignature(getDashboardViewConfigSignature(editStartConfig));
      setEditHistory(
        pushDashboardEditHistory(
          createDashboardEditHistory(editStartConfig),
          nextConfig,
        ),
      );
      skipHistoryRecordRef.current = true;
      setDashboardViewConfig(nextConfig);
      setDashboardMode(DashboardMode.Edit);
    } else {
      const nextConfig: DashboardViewConfig = JSONFunctions.deserializeValue(
        DashboardViewConfigUtil.addComponentToDashboard({
          component: newComponent,
          dashboardViewConfig: dashboardViewConfig,
        }),
      ) as DashboardViewConfig;
      setDashboardViewConfig(nextConfig);
    }

    setSelectedComponentId(newComponent.componentId);
    setActiveComponentId(newComponent.componentId);
    setPendingScrollComponentId(newComponent.componentId);
  };

  const openBlankTemplatePicker: () => void = (): void => {
    if (!canEditDashboard) {
      return;
    }
    setTemplatePickerState(INITIAL_DASHBOARD_TEMPLATE_PICKER_STATE);
    setIsTemplatePickerOpen(true);
  };

  const applyTemplateToBlankBoard: (
    template: DashboardPickerTemplate,
  ) => void = (template: DashboardPickerTemplate): void => {
    if (!canEditDashboard) {
      return;
    }

    const templateConfig: DashboardViewConfig | null = getTemplateConfig(
      template.type,
    );

    if (!templateConfig) {
      setIsTemplatePickerOpen(false);
      return;
    }

    const populatedConfig: DashboardViewConfig =
      DashboardViewConfigUtil.normalizeLayout({
        ...(JSONFunctions.deserializeValue(
          templateConfig,
        ) as DashboardViewConfig),
        ...(dashboardViewConfig.versionHistory
          ? { versionHistory: dashboardViewConfig.versionHistory }
          : {}),
      });

    if (!isEditMode) {
      setSaveError(null);
      setSaveConflict(null);
      timeRangeZoom.resetZoom();

      const editStartConfig: DashboardViewConfig =
        DashboardViewConfigUtil.normalizeLayout(dashboardViewConfig);
      editStartConfigRef.current = editStartConfig;
      setEditStartSignature(getDashboardViewConfigSignature(editStartConfig));
      setEditHistory(
        pushDashboardEditHistory(
          createDashboardEditHistory(editStartConfig),
          populatedConfig,
        ),
      );
      skipHistoryRecordRef.current = true;
      setDashboardViewConfig(populatedConfig);
      setDashboardMode(DashboardMode.Edit);
    } else {
      setDashboardViewConfig(populatedConfig);
    }

    syncVariablesFromConfig(populatedConfig);
    setSelectedComponentId(null);
    setActiveComponentId(null);
    setIsTemplatePickerOpen(false);
    Toast.info(
      translator.translateText(
        "Template applied into edit mode. Click Save Changes to publish.",
      ) || "Template applied into edit mode. Click Save Changes to publish.",
    );
  };

  const pickedBlankTemplate: DashboardPickerTemplate | null = useMemo(() => {
    return DASHBOARD_TEMPLATE_PICKER_RULES.getActiveTemplate(
      templatePickerState,
    );
  }, [templatePickerState]);

  /*
   * A widget that cannot be drawn offers Edit widget (DashboardWidgetFallback):
   * edit mode with that widget's settings open, where it can be fixed or
   * deleted. Handed to the canvas only for someone who may edit the board.
   */
  const editWidget: (componentId: ObjectID) => void = (
    componentId: ObjectID,
  ): void => {
    if (!canEditDashboard) {
      return;
    }
    startEditing();
    setSelectedComponentId(componentId);
  };

  // The full-screen view's name, for a screen reader: what the region is.
  const fullScreenLabel: string =
    translator.translateText("Full-screen dashboard") ||
    "Full-screen dashboard";

  if (error || isLoading) {
    const status: ReactElement = error ? (
      <ErrorMessage message={error} />
    ) : (
      <PageSkeleton />
    );

    if (!isFullScreen) {
      return status;
    }

    /*
     * Full screen from its address (a new tab, a bookmark) before the board
     * is there: over the window from the first frame, and a board that
     * could not be read says why above the way back.
     */
    return (
      <div
        ref={dashboardViewRef}
        className={DASHBOARD_FULL_SCREEN_VIEW_CLASS_NAME}
        style={{ background: "var(--ou-background-primary, #f8f9fb)" }}
        role="region"
        aria-label={fullScreenLabel}
        tabIndex={-1}
        data-testid={DASHBOARD_VIEW_TEST_ID}
        data-full-screen="true"
      >
        <div className="mt-3 md:mx-3">
          {status}
          {error ? (
            <div className="mt-3 flex justify-center">
              <Button
                title="Exit Full Screen"
                icon={IconProp.Collapse}
                buttonStyle={ButtonStyleType.NORMAL}
                onClick={fullScreen.exit}
                dataTestId={DASHBOARD_EXIT_FULL_SCREEN_BUTTON_TEST_ID}
              />
            </div>
          ) : (
            <></>
          )}
        </div>
      </div>
    );
  }

  /*
   * The board's card, inset from its sides like the toolbar beside the
   * side menu (md:mx-3); below md it lines up with the page's own menu.
   */
  const canvas: ReactElement = (
    <div
      ref={dashboardCanvasRef}
      className="px-1 pb-4 mb-4 rounded-2xl border border-gray-200/60 md:mx-3"
      style={{
        background: "var(--ou-surface-primary, #ffffff)",
        boxShadow: "var(--ou-card-shadow)",
      }}
    >
      <DashboardCanvas
        dashboardViewConfig={dashboardViewConfig}
        onDashboardViewConfigChange={handleConfigChange}
        onComponentSelected={handleComponentSelected}
        onComponentUnselected={handleComponentUnselected}
        onSettingsClose={handleSettingsClose}
        activeComponentId={activeComponentId}
        onComponentActivated={handleComponentActivated}
        onComponentDuplicate={handleDuplicateComponent}
        onComponentDelete={handleDeleteComponent}
        dashboardStartAndEndDate={startAndEndDate}
        selectedComponentId={selectedComponentId}
        isEditMode={isEditMode}
        currentTotalDashboardWidthInPx={dashboardTotalWidth}
        metrics={metricsBundle}
        refreshTick={refreshTick}
        variables={dashboardVariables}
        chartSyncId={props.dashboardId.toString()}
        dashboardId={props.dashboardId.toString()}
        onDashboardTimeRangeSelect={timeRangeZoom.zoomToTimeRange}
        onDashboardTimeRangeReset={timeRangeZoom.resetZoom}
        isDashboardTimeRangeZoomed={timeRangeZoom.isZoomed}
        onAddWidgetClick={canEditDashboard ? startWithFirstWidget : undefined}
        starterWidgets={
          canEditDashboard ? (
            <BlankCanvasStarterWidgets
              onQuickAddWidget={startWithStarterWidget}
            />
          ) : undefined
        }
        onStartFromTemplateClick={
          canEditDashboard ? openBlankTemplatePicker : undefined
        }
        onEditWidgetClick={canEditDashboard ? editWidget : undefined}
        getWidgetTypeText={getWidgetTypeBadgeText}
        isPlayback={isPlayback}
        landingWidgetId={linkedWidgetId || undefined}
        onLandingWidgetMissing={onLinkedWidgetMissing}
      />
    </div>
  );

  /*
   * The dashboard is as wide as the place it is shown in, a phone's screen
   * included: its board lays its widgets out in that width (Canvas,
   * DashboardBoardLayout). It used to be at least 1000px wide, so a phone
   * scrolled the whole page sideways with the toolbar past its right edge,
   * and beside the side menu even a 1280px window did.
   */

  // A playlist's turn: the board alone, below the player's bar.
  if (isPlayback) {
    return (
      <div
        ref={dashboardViewRef}
        className="pt-3"
        style={{
          background: "var(--ou-background-primary, #f8f9fb)",
        }}
      >
        {canvas}
      </div>
    );
  }

  /*
   * One box, the page's column or the whole window: going full screen and
   * back only changes how it is drawn, so the toolbar and the board keep
   * everything they hold - a board being edited stays edited, and nothing
   * is read again.
   */
  return (
    <div
      ref={dashboardViewRef}
      className={
        isFullScreen ? DASHBOARD_FULL_SCREEN_VIEW_CLASS_NAME : "min-h-screen"
      }
      style={{
        background: isEditMode
          ? "linear-gradient(135deg, var(--ou-background-primary, #f8fafc) 0%, var(--ou-surface-secondary, #f1f5f9) 100%)"
          : "var(--ou-background-primary, #f8f9fb)",
      }}
      role={isFullScreen ? "region" : undefined}
      aria-label={isFullScreen ? fullScreenLabel : undefined}
      tabIndex={isFullScreen ? -1 : undefined}
      data-testid={DASHBOARD_VIEW_TEST_ID}
      data-full-screen={isFullScreen ? "true" : "false"}
    >
      <DashboardToolbar
        dashboardMode={isEditMode ? DashboardMode.Edit : DashboardMode.View}
        /*
         * Full screen: the dashboard alone, over the whole window - and the
         * browser's own full screen, where it allows it. It used to be the
         * board alone, in the browser's full screen: no time range, no
         * auto-refresh, no editing, and an alert in English where the
         * browser had none.
         */
        onFullScreenClick={fullScreen.enter}
        isFullScreen={isFullScreen}
        onExitFullScreenClick={fullScreen.exit}
        canFillScreen={fullScreen.canFillScreen}
        onFillScreenClick={fullScreen.fillScreen}
        onOpenInNewTabClick={props.onOpenInNewTab}
        dashboardViewConfig={dashboardViewConfig}
        dashboardName={dashboardName}
        dashboardDescription={dashboardDescription}
        hasUnsavedChanges={hasUnsavedChanges}
        isSaving={isSaving}
        canUndo={canUndo}
        canRedo={canRedo}
        onUndoClick={handleUndo}
        onRedoClick={handleRedo}
        onVersionHistoryClick={() => {
          setIsVersionHistoryOpen(true);
        }}
        versionCount={dashboardViewConfig.versionHistory?.length || 0}
        onSaveClick={() => {
          saveChanges()
            .then(() => {
              /*
               * Said in the corner as edit mode ends, as a save says it
               * worked anywhere (#9120); the toolbar said Unsaved changes
               * until now (#7403). The leave question says it itself.
               */
              Toast.success(
                translator.translateText(CHANGES_SAVED) || CHANGES_SAVED,
              );
            })
            .catch((err: Error) => {
              if (!isDashboardSaveConflictError(err)) {
                // The board says why above itself, in edit mode, its work kept.
                setSaveError(API.getFriendlyErrorMessage(err));
              }
            });
        }}
        startAndEndDate={startAndEndDate}
        onStartAndEndDateChange={(
          newStartAndEndDate: RangeStartAndEndDateTime,
        ) => {
          /*
           * An explicit pick, a new baseline: a preset is remembered for
           * this dashboard and goes in the address, a custom range is not.
           */
          viewerSettings.pickTimeRange(newStartAndEndDate);
        }}
        defaultTimeRange={viewerSettings.defaultTimeRange}
        isOnDefaultTimeRange={viewerSettings.isOnDefaultTimeRange}
        onDefaultTimeRangeSelect={viewerSettings.pickDefaultTimeRange}
        isTimeRangeZoomed={timeRangeZoom.isZoomed}
        onResetTimeRangeZoom={timeRangeZoom.resetZoom}
        onCancelEditClick={async () => {
          // load the dashboard view config again
          setSaveError(null);
          setSaveConflict(null);
          setSelectedComponentId(null);
          setActiveComponentId(null);
          setDashboardMode(DashboardMode.View);
          await fetchDashboardViewConfig();
        }}
        canEditDashboard={canEditDashboard}
        editDashboardDisabledReason={editGate.disabledReason}
        onShareClick={props.onShareClick}
        onEditClick={startEditing}
        isAddWidgetModalOpen={isAddWidgetModalOpen}
        onAddWidgetModalOpenChange={setIsAddWidgetModalOpen}
        autoRefreshInterval={autoRefreshInterval}
        onAutoRefreshIntervalChange={(interval: AutoRefreshInterval) => {
          viewerSettings.pickAutoRefreshInterval(interval);
        }}
        defaultAutoRefreshInterval={viewerSettings.defaultAutoRefreshInterval}
        isOnDefaultAutoRefresh={viewerSettings.isOnDefaultAutoRefresh}
        onDefaultAutoRefreshSelect={
          viewerSettings.pickDefaultAutoRefreshInterval
        }
        onDashboardDefaultsChange={(defaults: {
          timeRange?: TimeRange | undefined;
          refreshInterval?: AutoRefreshInterval | undefined;
          rowHeight?: DashboardRowHeight | undefined;
        }) => {
          /*
           * Set on purpose, in the config being edited: saved with Save
           * Changes, thrown away with Discard Changes.
           */
          setDashboardViewConfig((previous: DashboardViewConfig) => {
            const next: DashboardViewConfig = { ...previous };

            if (defaults.timeRange) {
              next.timeRange = defaults.timeRange;
            }

            if (defaults.refreshInterval) {
              next.refreshInterval = defaults.refreshInterval;
            }

            if (
              defaults.rowHeight &&
              defaults.rowHeight !== getDashboardRowHeight(previous.rowHeight)
            ) {
              next.rowHeight = defaults.rowHeight;

              /*
               * Standard is what a dashboard that names no row height is
               * drawn with: named none again, one that was tried on Compact
               * and put back has nothing to save.
               */
              if (defaults.rowHeight === DashboardRowHeight.Standard) {
                delete next.rowHeight;
              }
            }

            return next;
          });
        }}
        isRefreshing={isRefreshing}
        onRefreshClick={dashboardRefresh.refresh}
        variables={dashboardVariables}
        telemetryAttributeOptions={telemetryAttributes}
        onVariableValueChange={(
          variableId: string,
          change: {
            selectedValue?: string | undefined;
            selectedValues?: Array<string> | undefined;
          },
        ) => {
          const updatedVariables: Array<DashboardVariable> =
            dashboardVariables.map((v: DashboardVariable) => {
              if (v.id === variableId) {
                /*
                 * Multi-select selections overwrite both fields so the
                 * stale scalar from a previous single-select doesn't
                 * survive an "All" multi-select.
                 */
                if (change.selectedValues !== undefined) {
                  return {
                    ...v,
                    selectedValues: change.selectedValues,
                    selectedValue: undefined,
                  };
                }
                return { ...v, selectedValue: change.selectedValue };
              }
              return v;
            });
          setDashboardVariables(updatedVariables);
          DashboardVariableUrlState.writeToBrowserUrl(updatedVariables);
          // Trigger refresh when variable changes
          dashboardRefresh.refresh();
        }}
        onVariablesDefinitionChange={(updated: Array<DashboardVariable>) => {
          /*
           * Persist new variable definitions onto the dashboard config (so
           * they survive a save) and reset the runtime selection state to
           * mirror them. Preserve any prior selectedValue for variables
           * that still exist by id so the user does not lose context when
           * they tweak an unrelated variable.
           */
          const priorById: Map<string, DashboardVariable> = new Map(
            dashboardVariables.map((v: DashboardVariable) => {
              return [v.id, v];
            }),
          );
          const next: Array<DashboardVariable> = updated.map(
            (v: DashboardVariable) => {
              const prior: DashboardVariable | undefined = priorById.get(v.id);
              if (
                prior?.type !== v.type ||
                Boolean(prior?.isMultiSelect) !== Boolean(v.isMultiSelect)
              ) {
                return {
                  ...v,
                  selectedValue: undefined,
                  selectedValues: undefined,
                };
              }
              if (v.type === DashboardVariableType.ProjectLabel) {
                const allowed: Set<string> = new Set(
                  (v.labelOptions || []).map(
                    (option: DashboardVariableOption) => {
                      return option.value;
                    },
                  ),
                );
                return {
                  ...v,
                  selectedValue:
                    prior.selectedValue && !allowed.has(prior.selectedValue)
                      ? ""
                      : prior.selectedValue,
                  selectedValues: prior.selectedValues?.filter(
                    (value: string) => {
                      return allowed.has(value);
                    },
                  ),
                };
              }
              return {
                ...v,
                selectedValue: prior?.selectedValue,
                selectedValues: prior?.selectedValues,
              };
            },
          );
          setDashboardVariables(next);
          setDashboardViewConfig({
            ...dashboardViewConfig,
            variables: updated,
          });
          DashboardVariableUrlState.writeToBrowserUrl(next);
          // Lazy-load telemetry attribute options for the autocomplete.
          loadTelemetryAttributesInBackground();
        }}
        onAddComponentClick={(componentType: DashboardComponentType) => {
          const newComponent: DashboardBaseComponent =
            createDefaultDashboardComponent(componentType);

          const newDashboardConfig: DashboardViewConfig =
            JSONFunctions.deserializeValue(
              DashboardViewConfigUtil.addComponentToDashboard({
                component: newComponent,
                dashboardViewConfig: dashboardViewConfig,
              }),
            ) as DashboardViewConfig;

          setDashboardViewConfig(newDashboardConfig);
          setSelectedComponentId(newComponent.componentId);
          setActiveComponentId(newComponent.componentId);
          setPendingScrollComponentId(newComponent.componentId);
        }}
      />
      {saveError ? (
        <div className="mb-3 md:mx-3">
          <ErrorMessage message={saveError} />
        </div>
      ) : (
        <></>
      )}
      {/*
       * A board whose variable picks among a kind of resource the project
       * has none of says so above its empty widgets (issue #11258).
       */}
      {isEditMode ? (
        <></>
      ) : (
        <DashboardResourceScopeNotice variables={dashboardVariables} />
      )}
      {canvas}
      {/*
       * Someone is leaving the board while it has unsaved changes: the
       * toolbar's Cancel question, put for leaving. Save Changes saves the
       * board as the toolbar's does, then goes where they were going; Keep
       * Editing stays on the board, as it was; Discard Changes goes without
       * saving. Last, so it opens above any dialog that is open on the
       * board.
       */}
      <LeaveWithoutSavingQuestion
        prompt={leavePrompt}
        description="You have unsaved changes to this dashboard. If you leave now, they will be lost."
        onSaveChanges={saveChanges}
      />

      {saveConflict ? (
        <DashboardSaveConflictModal
          conflict={saveConflict}
          onReloadLatest={() => {
            const latest: DashboardViewConfig = saveConflict.theirs;
            loadedUpdatedAtRef.current = saveConflict.theirsUpdatedAt;
            editStartConfigRef.current = latest;
            setEditStartSignature(getDashboardViewConfigSignature(latest));
            setDashboardViewConfig(latest);
            syncVariablesFromConfig(latest);
            setSaveConflict(null);
          }}
          onOverwriteWithMine={() => {
            const conflictToOverwrite: DashboardSaveConflict = saveConflict;
            setSaveConflict(null);
            saveDashboardViewConfig(conflictToOverwrite.ours, {
              forceOverwrite: true,
              conflictTheirs: conflictToOverwrite.theirs,
            })
              .then(() => {
                viewerSettings.applySavedDefaults(conflictToOverwrite.ours, {
                  followChangedDefaults: true,
                });
                setDashboardMode(DashboardMode.View);
                Toast.success(
                  translator.translateText(CHANGES_SAVED) || CHANGES_SAVED,
                );
              })
              .catch((err: Error) => {
                setSaveError(API.getFriendlyErrorMessage(err));
              });
          }}
          onClose={() => {
            setSaveConflict(null);
          }}
        />
      ) : (
        <></>
      )}

      {isVersionHistoryOpen ? (
        <DashboardVersionHistoryPanel
          currentConfig={dashboardViewConfig}
          canEditDashboard={canEditDashboard}
          onRestoreSnapshot={handleRestoreSnapshot}
          onClose={() => {
            setIsVersionHistoryOpen(false);
          }}
        />
      ) : (
        <></>
      )}

      {isTemplatePickerOpen && canEditDashboard ? (
        <Modal
          title="Start from a template"
          modalWidth={ModalWidth.Medium}
          onClose={() => {
            setIsTemplatePickerOpen(false);
          }}
          closeButtonText="Cancel"
          submitButtonText={
            pickedBlankTemplate ? "Use this template" : undefined
          }
          onSubmit={
            pickedBlankTemplate
              ? () => {
                  applyTemplateToBlankBoard(pickedBlankTemplate);
                }
              : undefined
          }
          portalWrapperTestId="dashboard-apply-template-modal"
        >
          <DashboardTemplatePicker
            state={templatePickerState}
            onStateChange={setTemplatePickerState}
            onUseTemplate={(template: DashboardPickerTemplate) => {
              applyTemplateToBlankBoard(template);
            }}
            onStartFromScratch={() => {
              setIsTemplatePickerOpen(false);
              startWithFirstWidget();
            }}
            isStartFromScratchChosen={false}
          />
        </Modal>
      ) : (
        <></>
      )}
    </div>
  );
};

export default DashboardViewer;
