import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import DashboardDockerImageListComponent from "Common/Types/Dashboard/DashboardComponents/DashboardDockerImageListComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import DashboardResourceListBase, {
  ResourceListColumn,
  ResourceListNameCell,
  ResourceListViewMode,
} from "./DashboardResourceListBase";
import { HoneycombTile } from "./DashboardResourceHoneycomb";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import DashboardResourceList from "../Utils/DashboardResourceList";
import DockerResource from "Common/Models/DatabaseModels/DockerResource";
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
import Includes from "Common/Types/BaseDatabase/Includes";
import Search from "Common/Types/BaseDatabase/Search";
import JSONFunctions from "Common/Types/JSONFunctions";
import ProjectUtil from "Common/UI/Utils/Project";
import DashboardModelQueryInterpolation, {
  AttributeToColumnMap,
} from "Common/Utils/Dashboard/ModelQueryVariableInterpolation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getUnnamedText } from "./DashboardWidgetFallbackWords";

const ATTRIBUTE_TO_COLUMN: AttributeToColumnMap = {
  "container.image.name": "name",
};

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardDockerImageListComponent;
}

const COLUMNS: Array<ResourceListColumn> = [
  { label: "Image", widthPct: "55%", sortKey: "name" },
  { label: "Image ID", widthPct: "20%" },
  { label: "Host", widthPct: "25%", sortKey: "host" },
];

const DashboardDockerImageListComponentElement: FunctionComponent<
  ComponentProps
> = (props: ComponentProps): ReactElement => {
  const [images, setImages] = useState<Array<DockerResource>>([]);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const translator: Translator = useTranslator();
  const widgetSort: DashboardListWidgetSort = useDashboardListWidgetSort(
    props,
    DashboardComponentType.DockerImageList,
  );

  const args: DashboardDockerImageListComponent["arguments"] =
    props.component.arguments;
  const maxRows: number = args.maxRows || 25;
  const dockerHostIds: Array<string> | undefined = args.dockerHostIds;
  const nameSearch: string | undefined = args.nameSearch;
  const viewMode: ResourceListViewMode =
    args.viewMode === "honeycomb" ? "honeycomb" : "list";

  const dockerHostIdsKey: string = (dockerHostIds || []).join(",");
  const nameSearchKey: string = (nameSearch || "").trim();

  /*
   * Only the newest read may draw: a viewer clicking through a column's
   * sorts starts a read per click, and an older, slower one must not
   * replace the order they ended on.
   */
  const readSequenceRef: React.MutableRefObject<number> = useRef<number>(0);

  const fetchImages: () => Promise<void> = useCallback(async () => {
    const readSequence: number = ++readSequenceRef.current;
    setIsLoading(true);

    const projectId: ReturnType<typeof ProjectUtil.getCurrentProjectId> =
      ProjectUtil.getCurrentProjectId();
    if (!DashboardResourceList.isPublic() && !projectId) {
      setIsLoading(false);
      setError("No project selected.");
      return;
    }

    try {
      const baseQuery: Record<string, unknown> = {
        projectId: projectId,
        kind: "Image",
      };

      if (dockerHostIds && dockerHostIds.length > 0) {
        baseQuery["dockerHostId"] = new Includes(dockerHostIds);
      }

      if (nameSearchKey) {
        baseQuery["name"] = new Search(nameSearchKey);
      }

      const query: Query<DockerResource> =
        DashboardModelQueryInterpolation.applyToQuery(
          baseQuery,
          props.variables,
          ATTRIBUTE_TO_COLUMN,
        ) as Query<DockerResource>;

      const listResult: ListResult<DockerResource> =
        await ModelAPI.getList<DockerResource>({
          modelType: DockerResource,
          requestOptions: DashboardResourceList.getRequestOptions(
            "docker-image",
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
            containerId: true,
            dockerHostId: true,
            dockerHost: {
              name: true,
            },
          } as JSONObject) as Select<DockerResource>,
          // The viewer's pick, else the widget's own sort, else by name.
          sort: widgetSort.modelSort as Sort<DockerResource>,
        });

      if (readSequence !== readSequenceRef.current) {
        return;
      }

      setImages(listResult.data);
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
    dockerHostIdsKey,
    nameSearchKey,
    props.variables,
    props.componentId,
    widgetSort.sortKey,
  ]);

  useEffect(() => {
    fetchImages();
  }, [fetchImages, props.refreshTick]);

  const honeycombTiles: Array<HoneycombTile> = images.map(
    (img: DockerResource): HoneycombTile => {
      const id: string = (img._id as string) || "";
      const name: string = (img.name as string) || getUnnamedText(translator);
      const imageId: string | undefined = img.containerId as string;
      const hostName: string | undefined = img.dockerHost?.name as string;

      return {
        id: id || name,
        status: "Image",
        color: "#3b82f6",
        tooltip: {
          title: name,
          details: [
            { label: "Image ID", value: imageId },
            { label: "Host", value: hostName },
          ],
        },
      };
    },
  );

  const rows: Array<ReactElement> = images.map((img: DockerResource) => {
    const id: string = (img._id as string) || "";
    const name: string = (img.name as string) || getUnnamedText(translator);
    const imageId: string | undefined = img.containerId as string;
    const hostName: string | undefined = img.dockerHost?.name as string;

    return (
      <tr
        key={id}
        className="hover:bg-gray-50/50 transition-colors duration-100 group"
      >
        <ResourceListNameCell
          name={name}
          className="px-3 py-2 text-xs text-gray-700 truncate font-mono"
        />
        <ResourceListNameCell
          name={imageId}
          className="px-3 py-2 text-xs text-gray-500 truncate font-mono"
        />
        <ResourceListNameCell
          name={hostName}
          className="px-3 py-2 text-xs text-gray-500 truncate"
        />
      </tr>
    );
  });

  return (
    <DashboardResourceListBase
      title={args.title}
      countLabel={{
        one: "{{count}} container image",
        other: "{{count}} container images",
      }}
      columns={COLUMNS}
      count={images.length}
      isLoading={isLoading}
      error={error}
      isEmpty={images.length === 0}
      emptyMessage="No images found"
      emptyIcon={IconProp.Cube}
      viewMode={viewMode}
      honeycombTiles={honeycombTiles}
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
  DashboardDockerImageListComponentElement,
  arePropsEqual,
);
