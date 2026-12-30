import React, { FunctionComponent, ReactElement } from "react";
import DashboardCephOsdListComponent from "Common/Types/Dashboard/DashboardComponents/DashboardCephOsdListComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import {
  ResourceListColumn,
  ResourceListNameCell,
  ResourceListViewMode,
} from "./DashboardResourceListBase";
import DashboardModelResourceListBase from "../../Infrastructure/DashboardModelResourceListBase";
import IconProp from "Common/Types/Icon/IconProp";
import Includes from "Common/Types/BaseDatabase/Includes";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import CephResource from "Common/Models/DatabaseModels/CephResource";
import JSONFunctions from "Common/Types/JSONFunctions";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import AppLink from "../../AppLink/AppLink";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import { AttributeToColumnMap } from "Common/Utils/Dashboard/ModelQueryVariableInterpolation";
import {
  HoneycombLegendItem,
  HoneycombTile,
} from "./DashboardResourceHoneycomb";
import { getUnnamedText } from "./DashboardWidgetFallbackWords";
import StorageUsageBar, {
  StorageUsageBarSize,
} from "Common/UI/Components/StorageUsage/StorageUsageBar";
import {
  StorageUsage,
  formatStorageUsedPercent,
} from "Common/Utils/Storage/StorageUsage";
import { getCephOsdStorageUsage } from "../../../Pages/Ceph/Utils/CephPartFacts";
import { toCephNumber } from "../../../Pages/Ceph/Utils/CephHealth";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translateText, Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * `ceph_daemon` is the datapoint label every per-OSD series carries
 * (osd.0, osd.1, ...) and is stored verbatim as CephResource.externalId,
 * so a dashboard variable bound to ceph_daemon narrows this list too.
 */
const ATTRIBUTE_TO_COLUMN: AttributeToColumnMap = {
  ceph_daemon: "externalId",
};

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardCephOsdListComponent;
}

const COLUMNS: Array<ResourceListColumn> = [
  { label: "OSD", widthPct: "20%", sortKey: "name" },
  { label: "Host", widthPct: "20%", sortKey: "host" },
  { label: "State", widthPct: "20%", sortKey: "state" },
  { label: "Used", widthPct: "22%" },
  { label: "Cluster", widthPct: "18%", sortKey: "cluster" },
];

/*
 * The classic OSD-wall palette: down-but-in is the dangerous state
 * (data is degraded and Ceph is waiting before it rebalances) so it is
 * red; up-but-out (draining/rebalancing away) is amber; down-and-out is
 * gray because the cluster has already re-replicated around it.
 */
const OSD_COLORS: {
  upIn: string;
  upOut: string;
  downIn: string;
  downOut: string;
  unknown: string;
} = {
  upIn: "#10b981",
  upOut: "#f59e0b",
  downIn: "#ef4444",
  downOut: "#6b7280",
  unknown: "#d1d5db",
};

const OSD_LEGEND: Array<HoneycombLegendItem> = [
  { label: "Up & In", color: OSD_COLORS.upIn },
  { label: "Up & Out", color: OSD_COLORS.upOut },
  { label: "Down & In", color: OSD_COLORS.downIn },
  { label: "Down & Out", color: OSD_COLORS.downOut },
  { label: "Unknown", color: OSD_COLORS.unknown },
];

const BASE_SELECT: Select<CephResource> = {
  _id: true,
  name: true,
  externalId: true,
  hostname: true,
  deviceClass: true,
  isUp: true,
  isIn: true,
  statBytes: true,
  statBytesUsed: true,
  lastSeenAt: true,
  cephClusterId: true,
  cephCluster: {
    name: true,
  },
};

/*
 * OSD rows and tiles deep-link to the OSD detail page; the route's
 * SubModelID is the CephResource externalId (the `ceph_daemon` label,
 * e.g. `osd.3`) — mirroring Pages/Ceph/View/Osds.tsx. Falls back to the
 * cluster's OSDs list when the externalId hasn't been ingested yet.
 */
function getOsdRoute(r: CephResource): Route | undefined {
  const clusterId: string = (r.cephClusterId?.toString() as string) || "";
  if (!clusterId) {
    return undefined;
  }
  const osdName: string = (r.externalId as string) || "";
  if (!osdName) {
    return RouteUtil.populateRouteParams(
      RouteMap[PageMap.CEPH_CLUSTER_VIEW_OSDS] as Route,
      { modelId: new ObjectID(clusterId) },
    );
  }
  return RouteUtil.populateRouteParams(
    RouteMap[PageMap.CEPH_CLUSTER_VIEW_OSD_DETAIL] as Route,
    {
      modelId: new ObjectID(clusterId),
      subModelId: new ObjectID(osdName),
    },
  );
}

function getOsdState(r: CephResource): {
  text: string;
  color: string;
  textColor: string;
} {
  const isUp: boolean | null | undefined = r.isUp as boolean | null | undefined;
  const isIn: boolean | null | undefined = r.isIn as boolean | null | undefined;

  /*
   * ModelAPI returns Postgres NULL columns as null (not undefined) — a
   * metadata-only fold creates the row before any ceph_osd_up/in
   * datapoint lands — so both must map to Unknown.
   */
  if (
    isUp === null ||
    isUp === undefined ||
    isIn === null ||
    isIn === undefined
  ) {
    return {
      text: "Unknown",
      color: OSD_COLORS.unknown,
      textColor: "var(--ou-text-muted, #6b7280)",
    };
  }
  if (isUp && isIn) {
    return {
      text: "Up & In",
      color: OSD_COLORS.upIn,
      textColor: "var(--ou-success-text, #047857)",
    };
  }
  if (isUp && !isIn) {
    return {
      text: "Up & Out",
      color: OSD_COLORS.upOut,
      textColor: "var(--ou-warning-text, #b45309)",
    };
  }
  if (!isUp && isIn) {
    return {
      text: "Down & In",
      color: OSD_COLORS.downIn,
      textColor: "var(--ou-danger-text, #b91c1c)",
    };
  }
  return {
    text: "Down & Out",
    color: OSD_COLORS.downOut,
    textColor: "var(--ou-text-secondary, #4b5563)",
  };
}

/*
 * How full the OSD's disk is, as the shared storage bar reads it (#9646):
 * amber past Ceph's nearfull ratio and red past its full ratio - the lines
 * the OSDs list and the cluster's Needs attention use - never this widget's
 * own. Null when the OSD reported no size.
 */
export function getCephOsdWidgetUsage(
  r: Pick<CephResource, "statBytes" | "statBytesUsed">,
): StorageUsage | null {
  return getCephOsdStorageUsage({
    usedBytes: toCephNumber(r.statBytesUsed),
    totalBytes: toCephNumber(r.statBytes),
  });
}

function getOsdDisplayName(r: CephResource): string {
  return (r.externalId as string) || (r.name as string) || getUnnamedText();
}

function renderOsdRow(r: CephResource): ReactElement {
  const id: string = (r._id as string) || "";
  const name: string = getOsdDisplayName(r);
  const state: { text: string; color: string; textColor: string } =
    getOsdState(r);
  const clusterName: string | undefined = r.cephCluster?.name as string;
  const route: Route | undefined = getOsdRoute(r);

  let detailLink: ReactElement = <span>{name}</span>;
  if (route) {
    detailLink = (
      <AppLink
        to={route}
        className="hover:underline text-gray-700 group-hover:text-blue-600"
      >
        {name}
      </AppLink>
    );
  }

  return (
    <tr
      key={id}
      className="hover:bg-gray-50/50 transition-colors duration-100 group"
    >
      <ResourceListNameCell
        name={name}
        className="px-3 py-2 text-xs text-gray-700 truncate"
      >
        {detailLink}
      </ResourceListNameCell>
      <ResourceListNameCell
        name={r.hostname as string}
        className="px-3 py-2 text-xs text-gray-500 truncate"
      />
      <td className="px-3 py-2">
        <span
          className="inline-flex items-center gap-1.5 text-xs font-medium"
          style={{ fontSize: "10px" }}
        >
          <span
            className="inline-block w-2 h-2 rounded-full"
            style={{ backgroundColor: state.color }}
          ></span>
          <span style={{ color: state.textColor }}>
            {translateText(state.text)}
          </span>
        </span>
      </td>
      <td className="px-3 py-2">
        <StorageUsageBar
          usage={getCephOsdWidgetUsage(r)}
          size={StorageUsageBarSize.Inline}
        />
      </td>
      <ResourceListNameCell
        name={clusterName}
        className="px-3 py-2 text-xs text-gray-500 truncate"
      />
    </tr>
  );
}

function buildOsdTile(r: CephResource, language: string): HoneycombTile {
  const id: string = (r._id as string) || "";
  const name: string = getOsdDisplayName(r);
  const state: { text: string; color: string; textColor: string } =
    getOsdState(r);
  const clusterName: string | undefined = r.cephCluster?.name as string;
  const usage: StorageUsage | null = getCephOsdWidgetUsage(r);

  return {
    id: id || name,
    status: state.text,
    color: state.color,
    route: getOsdRoute(r),
    tooltip: {
      title: name,
      details: [
        { label: "Host", value: r.hostname as string },
        { label: "Class", value: r.deviceClass as string },
        {
          label: "Used",
          // In the reader's digits, as the bar writes it.
          value: usage ? formatStorageUsedPercent(usage, language) : undefined,
        },
        { label: "Cluster", value: clusterName },
      ],
    },
  };
}

const DashboardCephOsdListComponentElement: FunctionComponent<
  ComponentProps
> = (props: ComponentProps): ReactElement => {
  const translator: Translator = useTranslator();
  const args: DashboardCephOsdListComponent["arguments"] =
    props.component.arguments;
  const stateFilter: string | undefined = args.stateFilter;

  const query: Query<CephResource> = {
    kind: "Osd",
  } as Query<CephResource>;

  if (args.cephClusterIds && args.cephClusterIds.length > 0) {
    (query as Record<string, unknown>)["cephClusterId"] = new Includes(
      args.cephClusterIds,
    );
  }

  if (stateFilter === "up") {
    (query as Record<string, unknown>)["isUp"] = true;
  } else if (stateFilter === "down") {
    (query as Record<string, unknown>)["isUp"] = false;
  } else if (stateFilter === "out") {
    (query as Record<string, unknown>)["isIn"] = false;
  }

  /*
   * Honeycomb is the default for this widget (the OSD wall) — the
   * component util seeds viewMode: "honeycomb", and an unset value falls
   * back to honeycomb too so template-created widgets get the wall.
   */
  const viewMode: ResourceListViewMode =
    args.viewMode === "list" ? "list" : "honeycomb";

  return (
    <DashboardModelResourceListBase<CephResource>
      modelType={CephResource}
      componentId={props.componentId}
      publicResourceType="ceph-resource"
      title={args.title}
      countLabel={{
        one: "{{count}} OSD",
        other: "{{count}} OSDs",
      }}
      emptyMessage="No Ceph OSDs found"
      emptyIcon={IconProp.SquareStack}
      columns={COLUMNS}
      maxRows={args.maxRows || 25}
      query={query}
      select={BASE_SELECT}
      componentType={DashboardComponentType.CephOsdList}
      widgetProps={props}
      refreshTick={props.refreshTick}
      variables={props.variables}
      attributeToColumn={ATTRIBUTE_TO_COLUMN}
      renderRow={renderOsdRow}
      viewMode={viewMode}
      renderHoneycombTile={(r: CephResource): HoneycombTile => {
        return buildOsdTile(r, translator.language);
      }}
      honeycombLegend={OSD_LEGEND}
    />
  );
};

function arePropsEqual(prev: ComponentProps, next: ComponentProps): boolean {
  if (
    prev.componentId.toString() !== next.componentId.toString() ||
    prev.refreshTick !== next.refreshTick ||
    prev.isEditMode !== next.isEditMode ||
    prev.isSelected !== next.isSelected ||
    prev.dashboardComponentWidthInPx !== next.dashboardComponentWidthInPx ||
    prev.dashboardComponentHeightInPx !== next.dashboardComponentHeightInPx
  ) {
    return false;
  }

  if (
    !JSONFunctions.deepEqual(prev.component.arguments, next.component.arguments)
  ) {
    return false;
  }

  return JSONFunctions.deepEqual(prev.variables, next.variables);
}

export default React.memo(DashboardCephOsdListComponentElement, arePropsEqual);
