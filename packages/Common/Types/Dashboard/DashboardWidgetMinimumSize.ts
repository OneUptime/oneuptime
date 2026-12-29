import DashboardBaseComponent from "./DashboardComponents/DashboardBaseComponent";
import DashboardComponentType, {
  isDashboardComponentType,
} from "./DashboardComponentType";

/*
 * The smallest each kind of widget can be made, in grid units (issue
 * #22008): the size at which what it draws can still be read. A widget is
 * ADDED larger than this - its util's getDefaultComponent - and an editor
 * who wants a denser board drags it down to here.
 *
 * Charts and lists used to be at least half the board wide, and three rows
 * tall, so no two of them could share a row with a third. A quarter of the
 * board and two rows is what they need: a chart its line, axes and one line
 * of legend, a list its title and a few rows, which scroll inside it.
 *
 * Every widget stores its own minimum in the dashboard's config, so the
 * saved ones carry the minimum of the day they were added. The reader
 * (StoredDashboardViewConfig) takes the smaller of that and this, so a
 * widget saved years ago can be made as small as a new one.
 *
 * packages/E2E/DashboardWidgetSizes draws every widget at its minimum.
 */
export type DashboardWidgetMinimumSize = Pick<
  DashboardBaseComponent,
  "minWidthInDashboardUnits" | "minHeightInDashboardUnits"
>;

type SizeFunction = (
  width: number,
  height: number,
) => DashboardWidgetMinimumSize;

const size: SizeFunction = (
  width: number,
  height: number,
): DashboardWidgetMinimumSize => {
  return {
    minHeightInDashboardUnits: height,
    minWidthInDashboardUnits: width,
  };
};

// A chart over time.
const CHART: DashboardWidgetMinimumSize = size(3, 2);

// A list or a table, which scrolls inside the widget.
const LIST: DashboardWidgetMinimumSize = size(3, 2);

const MINIMUM_SIZES: Readonly<
  Record<DashboardComponentType, DashboardWidgetMinimumSize>
> = {
  [DashboardComponentType.Chart]: CHART,
  [DashboardComponentType.DataSourceChart]: CHART,
  [DashboardComponentType.LogChart]: CHART,
  [DashboardComponentType.TraceChart]: CHART,

  // One figure fits in one cell.
  [DashboardComponentType.Value]: size(1, 1),
  [DashboardComponentType.DataSourceValue]: size(1, 1),

  // A dial, and the figure under it.
  [DashboardComponentType.Gauge]: size(2, 2),
  [DashboardComponentType.DataSourceGauge]: size(2, 2),

  // An SLO's ring or figure, its status and its target.
  [DashboardComponentType.Slo]: size(2, 2),

  // Words, the time, and a page of the reader's own.
  [DashboardComponentType.Text]: size(2, 1),
  [DashboardComponentType.Clock]: size(2, 1),
  [DashboardComponentType.Html]: size(2, 1),

  // A total and its trend, or a few lines of a breakdown.
  [DashboardComponentType.CloudCost]: size(3, 2),

  // A bar for each step; a column for each week.
  [DashboardComponentType.ProductAnalyticsFunnel]: size(3, 3),
  [DashboardComponentType.ProductAnalyticsRetention]: size(4, 3),

  // Three columns of names, with the flows between them.
  [DashboardComponentType.SecurityEventsFlow]: size(4, 3),

  [DashboardComponentType.NetworkMap]: size(3, 2),

  [DashboardComponentType.Table]: LIST,
  [DashboardComponentType.DataSourceTable]: LIST,
  [DashboardComponentType.TraceTable]: LIST,
  [DashboardComponentType.LogStream]: LIST,
  [DashboardComponentType.TraceList]: LIST,
  [DashboardComponentType.SecurityEventsList]: LIST,
  [DashboardComponentType.IncidentList]: LIST,
  [DashboardComponentType.AlertList]: LIST,
  [DashboardComponentType.MonitorList]: LIST,
  [DashboardComponentType.SloList]: LIST,
  [DashboardComponentType.KubernetesPodList]: LIST,
  [DashboardComponentType.KubernetesNodeList]: LIST,
  [DashboardComponentType.KubernetesNamespaceList]: LIST,
  [DashboardComponentType.KubernetesDeploymentList]: LIST,
  [DashboardComponentType.KubernetesStatefulSetList]: LIST,
  [DashboardComponentType.KubernetesDaemonSetList]: LIST,
  [DashboardComponentType.KubernetesJobList]: LIST,
  [DashboardComponentType.KubernetesCronJobList]: LIST,
  [DashboardComponentType.DockerHostList]: LIST,
  [DashboardComponentType.DockerContainerList]: LIST,
  [DashboardComponentType.DockerImageList]: LIST,
  [DashboardComponentType.DockerNetworkList]: LIST,
  [DashboardComponentType.DockerVolumeList]: LIST,
  [DashboardComponentType.DockerSwarmNodeList]: LIST,
  [DashboardComponentType.DockerSwarmServiceList]: LIST,
  [DashboardComponentType.PodmanHostList]: LIST,
  [DashboardComponentType.PodmanContainerList]: LIST,
  [DashboardComponentType.PodmanImageList]: LIST,
  [DashboardComponentType.PodmanNetworkList]: LIST,
  [DashboardComponentType.PodmanVolumeList]: LIST,
  [DashboardComponentType.HostList]: LIST,
  [DashboardComponentType.ProxmoxNodeList]: LIST,
  [DashboardComponentType.ProxmoxGuestList]: LIST,
  [DashboardComponentType.VMwareHostList]: LIST,
  [DashboardComponentType.VMwareVirtualMachineList]: LIST,
  [DashboardComponentType.XcpNgHostList]: LIST,
  [DashboardComponentType.XcpNgVmList]: LIST,
  [DashboardComponentType.CephOsdList]: LIST,
  [DashboardComponentType.CephPoolList]: LIST,
  [DashboardComponentType.StorageArrayVolumeList]: LIST,
  [DashboardComponentType.StorageArrayHardwareList]: LIST,
};

// The smallest a widget of this kind can be made: what a new one stores.
export function getWidgetMinimumSize(
  componentType: DashboardComponentType,
): DashboardWidgetMinimumSize {
  return { ...MINIMUM_SIZES[componentType] };
}

/*
 * The minimum a stored widget is edited with: the one stored on it, or its
 * kind's when that is smaller. Never larger than the stored one, so a widget
 * written smaller than its kind's minimum - by the API, or by Terraform -
 * keeps its size when the board is edited.
 */
export function getStoredWidgetMinimumSize(data: {
  componentType: string;
  stored: DashboardWidgetMinimumSize;
}): DashboardWidgetMinimumSize {
  // A kind this version does not draw keeps what it was stored with.
  if (!isDashboardComponentType(data.componentType)) {
    return data.stored;
  }

  const minimum: DashboardWidgetMinimumSize = MINIMUM_SIZES[data.componentType];

  return {
    minHeightInDashboardUnits: Math.min(
      data.stored.minHeightInDashboardUnits,
      minimum.minHeightInDashboardUnits,
    ),
    minWidthInDashboardUnits: Math.min(
      data.stored.minWidthInDashboardUnits,
      minimum.minWidthInDashboardUnits,
    ),
  };
}
