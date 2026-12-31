import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from "react";
import DashboardNetworkMapComponent from "Common/Types/Dashboard/DashboardComponents/DashboardNetworkMapComponent";
import { DEFAULT_MAX_SITES } from "Common/Utils/Dashboard/Components/DashboardNetworkMapComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import DashboardWidgetHeader from "./DashboardWidgetHeader";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";
import DashboardResourceListBase, {
  ResourceListColumn,
  ResourceListNameCell,
} from "./DashboardResourceListBase";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import DashboardResourceList from "../Utils/DashboardResourceList";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import API from "Common/UI/Utils/API/API";
import IconProp from "Common/Types/Icon/IconProp";
import DashboardWidgetError from "./DashboardWidgetError";
import DashboardWidgetEmpty from "./DashboardWidgetEmpty";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Query from "Common/Types/BaseDatabase/Query";
import Includes from "Common/Types/BaseDatabase/Includes";
import JSONFunctions from "Common/Types/JSONFunctions";
import ProjectUtil from "Common/UI/Utils/Project";
import ObjectID from "Common/Types/ObjectID";
import Color from "Common/Types/Color";
import Route from "Common/Types/API/Route";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import AppLink from "../../AppLink/AppLink";
import { MapViewport, mapScale } from "../../NetworkSite/Geo/GeoViewport";
import useMapBox, { MeasuredMapBox } from "../../NetworkSite/Geo/useMapBox";
import { SITE_HEALTH_COLORS } from "../../NetworkSite/SiteHealth";
import SiteHealthLegend from "../../NetworkSite/SiteHealthLegend";
import NetworkMapWidgetPicture from "./NetworkMapWidgetPicture";
import {
  NetworkMapMarker,
  NetworkMapSite,
  NetworkMapSiteInput,
  NetworkMapSitesResult,
  buildNetworkMapMarkers,
  countNetworkMapSitesInViewport,
  describeNetworkMap,
  describeNetworkMapCoverage,
  describeNetworkMapHealth,
  describeNetworkMapTroubles,
  fitNetworkMapViewport,
  resolveNetworkMapMaxSites,
  toNetworkMapSites,
} from "./NetworkMapWidgetData";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translateRecordName } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * The Network Map widget: this project's network sites drawn on the world,
 * each marker colored by the monitor status rolled up onto its site, by the
 * same rule and under the same legend as the full map's (SiteHealth).
 *
 * Deliberately a PICTURE rather than a place. The full Network Map page
 * (Pages/NetworkSite/NetworkMap) is a drill-down tool with its own zoom, pan
 * and hierarchy; a dashboard tile is glanced at from across a room, so this
 * one has no controls at all — it simply frames itself to the sites it drew
 * and says, in words above the map, how many of them are offline or
 * degraded. Which those are, each marker says under the pointer, and a press
 * on it leads on to them (NetworkMapWidgetPicture).
 *
 * All of the geometry, clustering and color decisions live in the react-free
 * NetworkMapWidgetData module so they stay unit-testable; this file is the
 * fetch and what is around the map.
 */

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardNetworkMapComponent;
}

const COLUMNS: Array<ResourceListColumn> = [
  { label: "Site", widthPct: "40%" },
  { label: "Type", widthPct: "25%" },
  { label: "Status", widthPct: "35%" },
];

/*
 * A key of the Dashboard's locales, looked up where it is drawn: the list
 * view's no-data row and the map's no-data line (#8038). Held in a
 * constant, it was never extracted, and read English on every board.
 */
const EMPTY_MESSAGE: string = translationKey(
  "No network sites with coordinates. Add latitude and longitude to a site to pin it on the map.",
);

// The same on a public dashboard, whose visitor has no site to add them to (#22194).
const PUBLIC_EMPTY_MESSAGE: string = translationKey(
  "No network sites with coordinates.",
);

interface FetchedSites {
  rows: Array<NetworkSite>;
  // The fetch came back at the cap, so there may be sites it never saw.
  isTruncated: boolean;
}

/*
 * A site's page in the app: nowhere on a public dashboard, whose viewer
 * would be sent to a sign-in.
 */
function getSiteRoute(siteId: string): Route | undefined {
  if (!siteId || DashboardResourceList.isPublic()) {
    return undefined;
  }
  return RouteUtil.populateRouteParams(
    RouteMap[PageMap.NETWORK_SITE_VIEW] as Route,
    { modelId: new ObjectID(siteId) },
  );
}

const DashboardNetworkMapComponentElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { isShort }: DashboardWidgetRoom = useDashboardWidgetRoom();
  const args: DashboardNetworkMapComponent["arguments"] =
    props.component.arguments;

  /*
   * COERCED, not type-tested. The settings form renders Max Sites as an
   * <input type="number"> whose onChange hands back `e.target.value` — a
   * STRING — and ArgumentsForm copies the form values into the component's
   * arguments verbatim. So the moment somebody edits this field it stops
   * being a number, and a `typeof === "number"` guard would silently ignore
   * the value they typed and keep fetching the default.
   *
   * Clamped one below LIMIT_PER_PROJECT because the fetch asks for one row
   * MORE than the cap (see below) and the server rejects a limit above it.
   */
  const maxSites: number = resolveNetworkMapMaxSites(
    args.maxSites,
    DEFAULT_MAX_SITES,
  );
  const viewMode: "map" | "list" = args.viewMode === "list" ? "list" : "map";
  const showLabels: boolean = args.showLabels !== false;
  const statusFilter: string | undefined = args.statusFilter;
  const networkSiteTypeIds: Array<string> | undefined = args.networkSiteTypeIds;
  const networkSiteTypeIdsKey: string = (networkSiteTypeIds || []).join(",");

  const [fetched, setFetched] = useState<FetchedSites>({
    rows: [],
    isTruncated: false,
  });
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const { setElement, box }: MeasuredMapBox = useMapBox();

  const fetchSites: () => Promise<void> = useCallback(async () => {
    setIsLoading(true);

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    if (!DashboardResourceList.isPublic() && !projectId) {
      setIsLoading(false);
      setError("No project selected.");
      return;
    }

    try {
      const query: Query<NetworkSite> = {
        projectId: projectId,
      } as Query<NetworkSite>;

      /*
       * Filtering on the joined status rather than on a status id keeps the
       * widget honest across projects: it goes by what that project marked as
       * operational, not by one hardcoded row. "down" is what boards have
       * saved for "Not operational only".
       */
      if (statusFilter === "down") {
        (query as Record<string, unknown>)["currentMonitorStatus"] = {
          isOperationalState: false,
        };
      } else if (statusFilter === "operational") {
        (query as Record<string, unknown>)["currentMonitorStatus"] = {
          isOperationalState: true,
        };
      }

      if (networkSiteTypeIds && networkSiteTypeIds.length > 0) {
        (query as Record<string, unknown>)["networkSiteTypeId"] = new Includes(
          networkSiteTypeIds,
        );
      }

      const listResult: ListResult<NetworkSite> =
        await ModelAPI.getList<NetworkSite>({
          modelType: NetworkSite,
          requestOptions: DashboardResourceList.getRequestOptions(
            "network-site",
            {
              componentId: props.componentId,
              variables: props.variables,
            },
          ),
          query: query,
          /*
           * One MORE than the cap, on purpose. Asking for exactly the cap
           * makes "a project with exactly 250 sites" indistinguishable from
           * "a project with 2,000" — both come back full — and the widget
           * would tell the first one that sites are being hidden from it.
           * The extra row is the answer, and it is dropped before drawing.
           */
          limit: maxSites + 1,
          skip: 0,
          select: {
            _id: true,
            name: true,
            /*
             * The type NAME comes from the networkSiteType relation, not
             * from NetworkSite.siteType — that column is the deprecated
             * pre-lookup-table string and is dropped in a follow-up PR.
             */
            networkSiteType: {
              name: true,
            },
            latitude: true,
            longitude: true,
            currentMonitorStatus: {
              name: true,
              color: true,
              priority: true,
              isOperationalState: true,
              isOfflineState: true,
            },
          },
          sort: {
            name: SortOrder.Ascending,
          },
        });

      setFetched({
        rows: listResult.data.slice(0, maxSites),
        isTruncated: listResult.data.length > maxSites,
      });
      setError(null);
    } catch (err: unknown) {
      setError(API.getFriendlyErrorMessage(err as Error));
    }

    setIsLoading(false);
  }, [
    maxSites,
    statusFilter,
    networkSiteTypeIdsKey,
    props.componentId,
    props.variables,
  ]);

  useEffect(() => {
    fetchSites();
  }, [fetchSites, props.refreshTick]);

  const parsed: NetworkMapSitesResult = useMemo(() => {
    return toNetworkMapSites(
      fetched.rows.map((row: NetworkSite): NetworkMapSiteInput => {
        const color: Color | undefined = row.currentMonitorStatus?.color as
          | Color
          | undefined;

        return {
          id: (row._id as string) || "",
          name: row.name as string,
          siteType: row.networkSiteType?.name as string,
          latitude: row.latitude as number,
          longitude: row.longitude as number,
          statusName: row.currentMonitorStatus?.name as string,
          statusColor: color ? color.toString() : null,
          statusPriority: row.currentMonitorStatus?.priority as number,
          isOperational: row.currentMonitorStatus?.isOperationalState,
          isOffline: row.currentMonitorStatus?.isOfflineState,
        };
      }),
      // A site's missing name and status, and a default status, in the reader's words.
      translator,
    );
  }, [fetched.rows, translator.language]);

  const sites: Array<NetworkMapSite> = parsed.sites;
  const emptyMessage: string = DashboardResourceList.isPublic()
    ? PUBLIC_EMPTY_MESSAGE
    : EMPTY_MESSAGE;

  const viewport: MapViewport = useMemo(() => {
    return fitNetworkMapViewport(sites, box);
  }, [sites, box]);
  const scale: number = mapScale(viewport, box);

  const markers: Array<NetworkMapMarker> = useMemo(() => {
    return buildNetworkMapMarkers({
      sites: sites,
      viewport: viewport,
      scale: scale,
      showLabels: showLabels,
      translator: translator,
    });
  }, [sites, viewport, scale, showLabels, translator.language]);

  const coverage: string = useMemo(() => {
    return describeNetworkMapCoverage(
      {
        siteCount: sites.length,
        inViewCount: countNetworkMapSitesInViewport(sites, viewport),
        unplacedCount: parsed.unplacedCount,
        isTruncated: fetched.isTruncated,
      },
      translator,
    );
  }, [
    sites,
    viewport,
    parsed.unplacedCount,
    fetched.isTruncated,
    translator.language,
  ]);

  const rows: Array<ReactElement> = useMemo(() => {
    return sites.map((site: NetworkMapSite): ReactElement => {
      const route: Route | undefined = getSiteRoute(site.id);
      const dotColor: string =
        site.statusColor || SITE_HEALTH_COLORS[site.health];

      return (
        <tr
          key={site.id}
          className="hover:bg-gray-50/50 transition-colors duration-100 group"
        >
          <ResourceListNameCell
            name={site.name}
            className="px-3 py-2 text-xs text-gray-700 truncate"
          >
            {route ? (
              <AppLink
                to={route}
                className="hover:underline text-gray-700 group-hover:text-blue-600"
              >
                {site.name}
              </AppLink>
            ) : (
              <span>{site.name}</span>
            )}
          </ResourceListNameCell>
          <ResourceListNameCell
            name={site.siteType}
            className="px-3 py-2 text-xs text-gray-500 truncate"
          />
          <td className="px-3 py-2">
            <span
              className="inline-flex items-center gap-1.5 text-xs font-medium"
              style={{ fontSize: "10px" }}
            >
              <span
                className="inline-block w-2 h-2 rounded-full"
                style={{ backgroundColor: dotColor }}
              ></span>
              <span className="text-gray-600">
                {/* By its list: the default "Offline" in the reader's words. */}
                {translateRecordName(
                  translator,
                  StateListType.MonitorStatus,
                  site.statusName,
                )}
              </span>
            </span>
          </td>
        </tr>
      );
    });
  }, [sites, translator.language]);

  /*
   * The list view is the same resource-list chrome every other inventory
   * widget uses, so a dashboard that mixes them stays visually of a piece.
   */
  if (viewMode === "list") {
    return (
      <DashboardResourceListBase
        title={args.title}
        countLabel={{
          one: "{{count}} site",
          other: "{{count}} sites",
        }}
        columns={COLUMNS}
        count={sites.length}
        isLoading={isLoading}
        error={error}
        isEmpty={sites.length === 0}
        emptyMessage={emptyMessage}
        emptyIcon={IconProp.Map}
        viewMode="list"
      >
        {rows}
      </DashboardResourceListBase>
    );
  }

  if (isLoading && sites.length === 0) {
    return (
      <div
        className="h-full flex flex-col animate-pulse"
        data-testid="network-map-widget-skeleton"
      >
        <div className="h-3 w-24 bg-gray-100 rounded mb-3"></div>
        <div className="flex-1 rounded-md bg-gray-50"></div>
      </div>
    );
  }

  /*
   * The map's own icon over its error line, as every widget draws one
   * (DashboardWidgetError). It drew an empty circle, with the error inside
   * it once more for a screen reader, which read it twice.
   */
  if (error) {
    return <DashboardWidgetError icon={IconProp.Map} error={error} />;
  }

  return (
    <div
      className="h-full overflow-hidden flex flex-col"
      data-testid="network-map-widget"
      style={{
        opacity: isLoading ? 0.5 : 1,
        transition: "opacity 0.2s ease-in-out",
      }}
    >
      <DashboardWidgetHeader
        title={
          args.title || (translator.translateText("Network Map") as string)
        }
        summary={describeNetworkMapHealth(sites, translator)}
        // The worst of it alone: "1 offline" of "1 offline · 2 degraded".
        narrowSummary={describeNetworkMapTroubles(sites, translator)[0]}
        summaryTestId="network-map-widget-summary"
      />

      {/*
       * No site to pin: the map's icon over the shared no-data line
       * (#8038), in the reader's language. It was English gray-400 words.
       */}
      {sites.length === 0 ? (
        <div className="flex-1 min-h-0 rounded-md border border-gray-100">
          <DashboardWidgetEmpty icon={IconProp.Map} message={emptyMessage} />
        </div>
      ) : (
        <NetworkMapWidgetPicture
          label={describeNetworkMap(sites, translator)}
          setElement={setElement}
          viewport={viewport}
          scale={scale}
          markers={markers}
          getSiteRoute={getSiteRoute}
        />
      )}

      {/*
       * What each color means and how many sites could be placed, under a
       * map tall enough to be read above them. A short widget is all map:
       * the line above it says how many sites are offline or degraded, and
       * each marker's tooltip says its site's status.
       */}
      {isShort ? null : (
        <div className="mt-2 flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-1">
          <SiteHealthLegend
            markers="sites"
            className="min-w-0 text-xs text-gray-500"
          />
          {/*
           * In the gray a widget's summary line is read in: gray-300 was
           * 1.5:1 on a light card, too faint to read (#7520).
           */}
          <span
            className="min-w-0 text-xs text-gray-500 tabular-nums"
            data-testid="network-map-widget-coverage"
          >
            {coverage}
          </span>
        </div>
      )}
    </div>
  );
};

/*
 * Deliberately does NOT compare props.variables, unlike every other
 * inventory-list widget.
 *
 * Dashboard variables bind to TELEMETRY attribute keys and are applied to a
 * widget's query by DashboardModelQueryInterpolation. NetworkSite is a plain
 * Postgres row with no telemetry attributes on it — there is no `deviceName`
 * or `k8s.namespace.name` to interpolate against — so this widget never
 * applies them, and re-rendering the map because an unrelated variable
 * changed would refetch and refit the frame for nothing.
 */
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

  return JSONFunctions.deepEqual(
    prev.component.arguments,
    next.component.arguments,
  );
}

export default React.memo(DashboardNetworkMapComponentElement, arePropsEqual);
