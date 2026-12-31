import React, { FunctionComponent, ReactElement } from "react";
import DashboardKubernetesPodListComponent from "Common/Types/Dashboard/DashboardComponents/DashboardKubernetesPodListComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import {
  ResourceListColumn,
  ResourceListNameCell,
  ResourceListViewMode,
} from "./DashboardResourceListBase";
import DashboardKubernetesResourceListBase from "./DashboardKubernetesResourceListBase";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import IconProp from "Common/Types/Icon/IconProp";
import Includes from "Common/Types/BaseDatabase/Includes";
import KubernetesResource from "Common/Models/DatabaseModels/KubernetesResource";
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
import { translateText } from "Common/UI/Utils/TranslateTemplate";
import { getUnnamedText } from "./DashboardWidgetFallbackWords";

/*
 * Both bare and `resource.*`-prefixed variants are mapped so widget
 * filtering works regardless of which form the dashboard variable
 * binds to. Templates ship variables under the `resource.*` form to
 * match how OTel resource attributes are stored in ClickHouse for
 * metric/log filtering; users who hand-author a variable against the
 * bare key (the form the attribute-key autocomplete sometimes shows)
 * still get list-level filtering.
 */
const ATTRIBUTE_TO_COLUMN: AttributeToColumnMap = {
  "k8s.pod.name": "name",
  "k8s.namespace.name": "namespaceKey",
  "resource.k8s.pod.name": "name",
  "resource.k8s.namespace.name": "namespaceKey",
};

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardKubernetesPodListComponent;
}

const COLUMNS: Array<ResourceListColumn> = [
  { label: "Pod", widthPct: "40%", sortKey: "name" },
  { label: "Namespace", widthPct: "20%", sortKey: "namespace" },
  { label: "Phase", widthPct: "15%", sortKey: "phase" },
  { label: "Cluster", widthPct: "25%", sortKey: "cluster" },
];

const PHASE_COLORS: Record<string, { dot: string; text: string }> = {
  Running: { dot: "#10b981", text: "var(--ou-success-text, #047857)" },
  Pending: { dot: "#f59e0b", text: "var(--ou-warning-text, #b45309)" },
  Succeeded: { dot: "#3b82f6", text: "var(--ou-link, #1d4ed8)" },
  Failed: { dot: "#ef4444", text: "var(--ou-danger-text, #b91c1c)" },
  Unknown: { dot: "#9ca3af", text: "var(--ou-text-muted, #6b7280)" },
};

const POD_LEGEND: Array<HoneycombLegendItem> = [
  { label: "Running", color: "#10b981" },
  { label: "Pending", color: "#f59e0b" },
  { label: "Succeeded", color: "#3b82f6" },
  { label: "Failed", color: "#ef4444" },
  { label: "Unknown", color: "#9ca3af" },
];

function buildPodTile(r: KubernetesResource): HoneycombTile {
  const id: string = (r._id as string) || "";
  const name: string = (r.name as string) || getUnnamedText();
  const namespace: string | undefined = r.namespaceKey as string;
  const phase: string = (r.phase as string) || "Unknown";
  const phaseStyle: { dot: string; text: string } =
    PHASE_COLORS[phase] || PHASE_COLORS["Unknown"]!;
  const clusterName: string | undefined = r.kubernetesCluster?.name as string;
  const clusterId: string = (r.kubernetesClusterId?.toString() as string) || "";

  let route: Route | undefined = undefined;
  if (clusterId && id) {
    route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_POD_DETAIL] as Route,
      { modelId: new ObjectID(clusterId), subModelId: new ObjectID(id) },
    );
  }

  return {
    id: id || name,
    status: phase,
    color: phaseStyle.dot,
    route: route,
    tooltip: {
      title: name,
      details: [
        { label: "Namespace", value: namespace },
        { label: "Cluster", value: clusterName },
      ],
    },
  };
}

function renderPodRow(r: KubernetesResource): ReactElement {
  const id: string = (r._id as string) || "";
  const name: string = (r.name as string) || getUnnamedText();
  const namespace: string | undefined = r.namespaceKey as string;
  const phase: string = (r.phase as string) || "Unknown";
  const phaseStyle: { dot: string; text: string } =
    PHASE_COLORS[phase] || PHASE_COLORS["Unknown"]!;
  const clusterName: string | undefined = r.kubernetesCluster?.name as string;
  const clusterId: string = (r.kubernetesClusterId?.toString() as string) || "";

  let detailLink: ReactElement = <span>{name}</span>;
  if (clusterId && id) {
    const route: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_POD_DETAIL] as Route,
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
        name={namespace}
        className="px-3 py-2 text-xs text-gray-500 truncate"
      />
      <td className="px-3 py-2">
        <span
          className="inline-flex items-center gap-1.5 text-xs font-medium"
          style={{ fontSize: "10px" }}
        >
          <span
            className="inline-block w-2 h-2 rounded-full"
            style={{ backgroundColor: phaseStyle.dot }}
          ></span>
          <span style={{ color: phaseStyle.text }}>{translateText(phase)}</span>
        </span>
      </td>
      <ResourceListNameCell
        name={clusterName}
        className="px-3 py-2 text-xs text-gray-500 truncate"
      />
    </tr>
  );
}

const DashboardKubernetesPodListComponentElement: FunctionComponent<
  ComponentProps
> = (props: ComponentProps): ReactElement => {
  const args: DashboardKubernetesPodListComponent["arguments"] =
    props.component.arguments;
  const podPhases: Array<string> | undefined = args.podPhases;

  const extraQuery: Record<string, unknown> | undefined =
    podPhases && podPhases.length > 0
      ? { phase: new Includes(podPhases) }
      : undefined;

  const viewMode: ResourceListViewMode =
    args.viewMode === "honeycomb" ? "honeycomb" : "list";

  return (
    <DashboardKubernetesResourceListBase
      componentId={props.componentId}
      componentType={DashboardComponentType.KubernetesPodList}
      widgetProps={props}
      title={args.title}
      countLabel={{
        one: "{{count}} pod",
        other: "{{count}} pods",
      }}
      emptyMessage="No pods found"
      emptyIcon={IconProp.Cube}
      columns={COLUMNS}
      kind="Pod"
      maxRows={args.maxRows || 25}
      kubernetesClusterIds={args.kubernetesClusterIds}
      namespaces={args.namespaces}
      extraQuery={extraQuery}
      refreshTick={props.refreshTick}
      variables={props.variables}
      attributeToColumn={ATTRIBUTE_TO_COLUMN}
      renderRow={renderPodRow}
      viewMode={viewMode}
      renderHoneycombTile={buildPodTile}
      honeycombLegend={POD_LEGEND}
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
  DashboardKubernetesPodListComponentElement,
  arePropsEqual,
);
