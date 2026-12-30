import React, { FunctionComponent, ReactElement } from "react";
import DashboardKubernetesNodeListComponent from "Common/Types/Dashboard/DashboardComponents/DashboardKubernetesNodeListComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import {
  ResourceListColumn,
  ResourceListNameCell,
  ResourceListViewMode,
} from "./DashboardResourceListBase";
import DashboardKubernetesResourceListBase from "./DashboardKubernetesResourceListBase";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import IconProp from "Common/Types/Icon/IconProp";
import KubernetesResource from "Common/Models/DatabaseModels/KubernetesResource";
import JSONFunctions from "Common/Types/JSONFunctions";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import AppLink from "../../AppLink/AppLink";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import { AttributeToColumnMap } from "Common/Utils/Dashboard/ModelQueryVariableInterpolation";
import { HoneycombTile } from "./DashboardResourceHoneycomb";
import {
  buildReadinessTile,
  READINESS_LEGEND,
} from "./DashboardKubernetesTileHelpers";
import { translateText } from "Common/UI/Utils/TranslateTemplate";
import { getUnnamedText } from "./DashboardWidgetFallbackWords";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

const ATTRIBUTE_TO_COLUMN: AttributeToColumnMap = {
  "k8s.node.name": "name",
  "resource.k8s.node.name": "name",
};

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardKubernetesNodeListComponent;
}

const COLUMNS: Array<ResourceListColumn> = [
  { label: "Node", widthPct: "40%", sortKey: "name" },
  { label: "Status", widthPct: "20%", sortKey: "status" },
  { label: "Pressure", widthPct: "20%" },
  { label: "Cluster", widthPct: "20%", sortKey: "cluster" },
];

function renderNodeRow(r: KubernetesResource): ReactElement {
  const id: string = (r._id as string) || "";
  const name: string = (r.name as string) || getUnnamedText();
  const isReady: boolean | undefined = r.isReady as boolean | undefined;
  const clusterName: string | undefined = r.kubernetesCluster?.name as string;
  const clusterId: string = (r.kubernetesClusterId?.toString() as string) || "";

  let detailLink: ReactElement = <span>{name}</span>;
  if (clusterId && id) {
    const route: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_NODE_DETAIL] as Route,
      { modelId: new ObjectID(clusterId), subModelId: new ObjectID(id) },
    );
    detailLink = (
      <AppLink
        to={route}
        className="hover:underline text-gray-700 group-hover:text-blue-600"
      >
        {name}
      </AppLink>
    );
  }

  const readyDot: string =
    isReady === true ? "#10b981" : isReady === false ? "#ef4444" : "#9ca3af";
  const readyText: string =
    isReady === true ? "Ready" : isReady === false ? "Not Ready" : "Unknown";
  const readyTextColor: string =
    isReady === true
      ? "var(--ou-success-text, #047857)"
      : isReady === false
        ? "var(--ou-danger-text, #b91c1c)"
        : "var(--ou-text-muted, #6b7280)";

  const pressures: Array<string> = [];
  if (r.hasMemoryPressure) {
    pressures.push("Mem");
  }
  if (r.hasDiskPressure) {
    pressures.push("Disk");
  }
  if (r.hasPidPressure) {
    pressures.push("PID");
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
      <td className="px-3 py-2">
        <span
          className="inline-flex items-center gap-1.5 text-xs font-medium"
          style={{ fontSize: "10px" }}
        >
          <span
            className="inline-block w-2 h-2 rounded-full"
            style={{ backgroundColor: readyDot }}
          ></span>
          <span style={{ color: readyTextColor }}>
            {translateText(readyText)}
          </span>
        </span>
      </td>
      <td className="px-3 py-2 text-xs">
        {pressures.length === 0 ? (
          <TableEmptyValue isSmall={true} />
        ) : (
          <span
            className="inline-flex items-center px-1.5 py-0.5 rounded font-medium border"
            style={{
              fontSize: "10px",
              color: "var(--ou-warning-text, #b45309)",
              borderColor: "color-mix(in srgb, #f59e0b 42%, transparent)",
              backgroundColor:
                "color-mix(in srgb, #f59e0b 14%, var(--ou-surface-primary, #ffffff))",
            }}
          >
            {pressures.join(", ")}
          </span>
        )}
      </td>
      <ResourceListNameCell
        name={clusterName}
        className="px-3 py-2 text-xs text-gray-500 truncate"
      />
    </tr>
  );
}

function buildNodeTile(r: KubernetesResource): HoneycombTile {
  const id: string = (r._id as string) || "";
  const clusterId: string = (r.kubernetesClusterId?.toString() as string) || "";

  let route: Route | undefined = undefined;
  if (clusterId && id) {
    route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_NODE_DETAIL] as Route,
      { modelId: new ObjectID(clusterId), subModelId: new ObjectID(id) },
    );
  }

  const pressures: Array<string> = [];
  if (r.hasMemoryPressure) {
    pressures.push("Mem");
  }
  if (r.hasDiskPressure) {
    pressures.push("Disk");
  }
  if (r.hasPidPressure) {
    pressures.push("PID");
  }

  return buildReadinessTile({
    resource: r,
    route: route,
    extraDetails:
      pressures.length > 0
        ? [{ label: "Pressure", value: pressures.join(", ") }]
        : undefined,
  });
}

const DashboardKubernetesNodeListComponentElement: FunctionComponent<
  ComponentProps
> = (props: ComponentProps): ReactElement => {
  const args: DashboardKubernetesNodeListComponent["arguments"] =
    props.component.arguments;
  const readinessFilter: string | undefined = args.readinessFilter;

  let extraQuery: Record<string, unknown> | undefined = undefined;
  if (readinessFilter === "ready") {
    extraQuery = { isReady: true };
  } else if (readinessFilter === "not-ready") {
    extraQuery = { isReady: false };
  }

  const viewMode: ResourceListViewMode =
    args.viewMode === "honeycomb" ? "honeycomb" : "list";

  return (
    <DashboardKubernetesResourceListBase
      componentId={props.componentId}
      componentType={DashboardComponentType.KubernetesNodeList}
      widgetProps={props}
      title={args.title}
      countLabel={{
        one: "{{count}} node",
        other: "{{count}} nodes",
      }}
      emptyMessage="No nodes found"
      emptyIcon={IconProp.Server}
      columns={COLUMNS}
      kind="Node"
      maxRows={args.maxRows || 25}
      kubernetesClusterIds={args.kubernetesClusterIds}
      extraQuery={extraQuery}
      refreshTick={props.refreshTick}
      variables={props.variables}
      attributeToColumn={ATTRIBUTE_TO_COLUMN}
      renderRow={renderNodeRow}
      viewMode={viewMode}
      renderHoneycombTile={buildNodeTile}
      honeycombLegend={READINESS_LEGEND}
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

export default React.memo(
  DashboardKubernetesNodeListComponentElement,
  arePropsEqual,
);
