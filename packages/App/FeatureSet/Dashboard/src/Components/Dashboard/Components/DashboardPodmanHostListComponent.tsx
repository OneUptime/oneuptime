import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import DashboardPodmanHostListComponent from "Common/Types/Dashboard/DashboardComponents/DashboardPodmanHostListComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import DashboardResourceListBase, {
  ResourceListColumn,
  ResourceListNameCell,
  ResourceListViewMode,
} from "./DashboardResourceListBase";
import {
  HoneycombLegendItem,
  HoneycombTile,
} from "./DashboardResourceHoneycomb";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import DashboardResourceList from "../Utils/DashboardResourceList";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import API from "Common/UI/Utils/API/API";
import IconProp from "Common/Types/Icon/IconProp";
import Select from "Common/Types/BaseDatabase/Select";
import Sort from "Common/Types/BaseDatabase/Sort";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import { JSONObject } from "Common/Types/JSON";
import useDashboardListWidgetSort, {
  DashboardListWidgetSort,
} from "../Utils/UseDashboardListWidgetSort";
import Query from "Common/Types/BaseDatabase/Query";
import JSONFunctions from "Common/Types/JSONFunctions";
import ProjectUtil from "Common/UI/Utils/Project";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import AppLink from "../../AppLink/AppLink";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import DashboardModelQueryInterpolation, {
  AttributeToColumnMap,
} from "Common/Utils/Dashboard/ModelQueryVariableInterpolation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { getUnnamedText } from "./DashboardWidgetFallbackWords";
import { formatHostContainerCounts } from "./HostListFigures";
import HostOperatingSystem from "Common/Utils/Host/HostOperatingSystem";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardPodmanHostListComponent;
}

const COLUMNS: Array<ResourceListColumn> = [
  { label: "Host", widthPct: "40%", sortKey: "name" },
  { label: "Status", widthPct: "20%", sortKey: "status" },
  { label: "Containers", widthPct: "20%", sortKey: "containers" },
  { label: "OS", widthPct: "20%", sortKey: "os" },
];

const HONEYCOMB_LEGEND: Array<HoneycombLegendItem> = [
  { label: "Connected", color: "#10b981" },
  { label: "Disconnected", color: "#9ca3af" },
];

const ATTRIBUTE_TO_COLUMN: AttributeToColumnMap = {
  "host.name": "name",
};

const DashboardPodmanHostListComponentElement: FunctionComponent<
  ComponentProps
> = (props: ComponentProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [hosts, setHosts] = useState<Array<PodmanHost>>([]);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const widgetSort: DashboardListWidgetSort = useDashboardListWidgetSort(
    props,
    DashboardComponentType.PodmanHostList,
  );

  const args: DashboardPodmanHostListComponent["arguments"] =
    props.component.arguments;
  const maxRows: number = args.maxRows || 25;
  const statusFilter: string | undefined = args.statusFilter;
  const viewMode: ResourceListViewMode =
    args.viewMode === "honeycomb" ? "honeycomb" : "list";

  /*
   * Only the newest read may draw: a viewer clicking through a column's
   * sorts starts a read per click, and an older, slower one must not
   * replace the order they ended on.
   */
  const readSequenceRef: React.MutableRefObject<number> = useRef<number>(0);

  const fetchHosts: () => Promise<void> = useCallback(async () => {
    const readSequence: number = ++readSequenceRef.current;
    setIsLoading(true);

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    if (!DashboardResourceList.isPublic() && !projectId) {
      setIsLoading(false);
      setError("No project selected.");
      return;
    }

    try {
      /*
       * Archived Podman hosts are left out, as Infrastructure → Podman leaves them out: archiving
       * one there takes it off this list too (issue #11257).
       */
      const baseQuery: Record<string, unknown> = {
        projectId: projectId,
        isArchived: false,
      };

      if (statusFilter === "connected") {
        baseQuery["otelCollectorStatus"] = "connected";
      } else if (statusFilter === "disconnected") {
        baseQuery["otelCollectorStatus"] = "disconnected";
      }

      const query: Query<PodmanHost> =
        DashboardModelQueryInterpolation.applyToQuery(
          baseQuery,
          props.variables,
          ATTRIBUTE_TO_COLUMN,
        ) as Query<PodmanHost>;

      const listResult: ListResult<PodmanHost> =
        await ModelAPI.getList<PodmanHost>({
          modelType: PodmanHost,
          requestOptions: DashboardResourceList.getRequestOptions(
            "podman-host",
            {
              componentId: props.componentId,
              variables: props.variables,
              viewerSort: widgetSort.viewerPick,
            },
          ),
          query: query,
          limit: maxRows,
          skip: 0,
          select: widgetSort.withSortSelect({
            _id: true,
            name: true,
            otelCollectorStatus: true,
            containersRunning: true,
            containersStopped: true,
            containersPaused: true,
            osType: true,
            osVersion: true,
          } as JSONObject) as Select<PodmanHost>,
          // The viewer's pick, else the widget's own sort, else by name.
          sort: widgetSort.modelSort as Sort<PodmanHost>,
        });

      if (readSequence !== readSequenceRef.current) {
        return;
      }

      setHosts(listResult.data);
      setError(null);
    } catch (err: unknown) {
      if (readSequence !== readSequenceRef.current) {
        return;
      }

      setError(API.getFriendlyErrorMessage(err as Error));
    }

    setIsLoading(false);
  }, [
    maxRows,
    statusFilter,
    props.variables,
    props.componentId,
    widgetSort.sortKey,
  ]);

  useEffect(() => {
    fetchHosts();
  }, [fetchHosts, props.refreshTick]);

  const honeycombTiles: Array<HoneycombTile> = hosts.map(
    (host: PodmanHost): HoneycombTile => {
      const id: string = (host._id as string) || "";
      const name: string = (host.name as string) || getUnnamedText(translator);
      const status: string =
        (host.otelCollectorStatus as string) || "disconnected";
      const isConnected: boolean = status === "connected";
      const running: number = (host.containersRunning as number) || 0;
      const stopped: number = (host.containersStopped as number) || 0;
      const osType: string | undefined = host.osType as string;
      const osVersion: string = (host.osVersion as string) || "";

      const route: Route | undefined = id
        ? RouteUtil.populateRouteParams(
            RouteMap[PageMap.PODMAN_HOST_VIEW] as Route,
            { modelId: new ObjectID(id) },
          )
        : undefined;

      return {
        id: id || name,
        status: isConnected ? "Connected" : "Disconnected",
        color: isConnected ? "#10b981" : "#9ca3af",
        route: route,
        tooltip: {
          title: name,
          details: [
            {
              label: "Containers",
              // In the reader's words and digits (#7519).
              value: formatHostContainerCounts(running, stopped, translator),
            },
            {
              label: "OS",
              value: HostOperatingSystem.describe({ osType, osVersion }) || "",
            },
          ],
        },
      };
    },
  );

  const rows: Array<ReactElement> = hosts.map((host: PodmanHost) => {
    const id: string = (host._id as string) || "";
    const name: string = (host.name as string) || getUnnamedText(translator);
    const status: string =
      (host.otelCollectorStatus as string) || "disconnected";
    const isConnected: boolean = status === "connected";
    const running: number = (host.containersRunning as number) || 0;
    const stopped: number = (host.containersStopped as number) || 0;
    const paused: number = (host.containersPaused as number) || 0;
    const osType: string | undefined = host.osType as string;
    const osVersion: string = (host.osVersion as string) || "";

    const route: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.PODMAN_HOST_VIEW] as Route,
      { modelId: new ObjectID(id) },
    );

    return (
      <tr
        key={id}
        className="hover:bg-gray-50/50 transition-colors duration-100 group"
      >
        <ResourceListNameCell
          name={name}
          className="px-3 py-2 text-xs text-gray-700 truncate"
        >
          <AppLink
            to={route}
            className="hover:underline text-gray-700 group-hover:text-blue-600"
          >
            {name}
          </AppLink>
        </ResourceListNameCell>
        <td className="px-3 py-2">
          <span
            className="inline-flex items-center gap-1.5 text-xs font-medium"
            style={{ fontSize: "10px" }}
          >
            <span
              className="inline-block w-2 h-2 rounded-full"
              style={{
                backgroundColor: isConnected ? "#10b981" : "#9ca3af",
              }}
            ></span>
            <span
              style={{
                color: isConnected
                  ? "var(--ou-success-text, #047857)"
                  : "var(--ou-text-muted, #6b7280)",
              }}
            >
              {translator.translateText(
                isConnected ? "Connected" : "Disconnected",
              )}
            </span>
          </span>
        </td>
        <td className="px-3 py-2 text-xs text-gray-600 tabular-nums">
          <span className="text-emerald-600 font-medium">
            {translator.formatNumber(running)}
          </span>
          <span className="text-gray-300 mx-1">/</span>
          <span>{translator.formatNumber(stopped)}</span>
          {paused > 0 ? (
            <>
              <span className="text-gray-300 mx-1">/</span>
              <span className="text-amber-600">
                {translator.formatNumber(paused)}
              </span>
            </>
          ) : null}
        </td>
        <ResourceListNameCell
          name={HostOperatingSystem.describe({ osType, osVersion })}
          className="px-3 py-2 text-xs text-gray-500 truncate"
        />
      </tr>
    );
  });

  return (
    <DashboardResourceListBase
      title={args.title}
      countLabel={{
        one: "{{count}} host",
        other: "{{count}} hosts",
      }}
      columns={COLUMNS}
      count={hosts.length}
      isLoading={isLoading}
      error={error}
      isEmpty={hosts.length === 0}
      emptyMessage="No Podman hosts found"
      emptyIcon={IconProp.Server}
      viewMode={viewMode}
      honeycombTiles={honeycombTiles}
      honeycombLegend={HONEYCOMB_LEGEND}
      sort={widgetSort.listSort}
    >
      {rows}
    </DashboardResourceListBase>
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
  DashboardPodmanHostListComponentElement,
  arePropsEqual,
);
