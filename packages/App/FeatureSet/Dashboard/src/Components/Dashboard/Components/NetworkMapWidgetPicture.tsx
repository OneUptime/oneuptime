import Route from "Common/Types/API/Route";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import Navigation from "Common/UI/Utils/Navigation";
import React, {
  FunctionComponent,
  ReactElement,
  useRef,
  useState,
} from "react";
import {
  MapViewport,
  viewBoxOfViewport,
} from "../../NetworkSite/Geo/GeoViewport";
import useMapGeometry, {
  MapGeometry,
} from "../../NetworkSite/Geo/useMapGeometry";
import MapBackdrop from "../../NetworkSite/MapBackdrop";
import { MarkedSite } from "../../NetworkSite/SiteHealth";
import {
  MapInkPlan,
  labelThreadInk,
  planMapInk,
  positionLineInk,
} from "../../NetworkSite/SiteMapInk";
import {
  MarkerName,
  MarkerShape,
  MarkerThread,
} from "../../NetworkSite/SiteMapMarks";
import SiteMarkerCard from "../../NetworkSite/SiteMarkerCard";
import SiteMarkerList from "../../NetworkSite/SiteMarkerList";
import { useIsDashboardWidgetPreview } from "./DashboardWidgetPreview";
import { NetworkMapMarker } from "./NetworkMapWidgetData";

/*
 * The map of the Network Map widget, drawn with the Network Map page's own
 * pieces: the outlines, states and lakes its frame calls for, a marker for
 * each site or for several near each other, and their names.
 *
 * Under the pointer and on the keyboard's focus a marker says how each of its
 * sites is, the worst first. A press on one site's marker opens the site, and
 * one on a marker of several opens the list of them. There is nothing to zoom
 * or pan with: the frame holds every site, and the wheel scrolls the board.
 */

export interface ComponentProps {
  // What a screen reader is told the map is.
  label: string;
  // The `ref` of the box it fills, which the frame has the shape of.
  setElement: (element: HTMLDivElement | null) => void;
  viewport: MapViewport;
  // How many screen units one unit of the world takes (mapScale).
  scale: number;
  markers: ReadonlyArray<NetworkMapMarker>;
  // Where a site opens; nowhere on a public dashboard, whose viewer has no app.
  getSiteRoute: (siteId: string) => Route | undefined;
}

const NetworkMapWidgetPicture: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { markers, scale }: ComponentProps = props;
  const geometry: MapGeometry = useMapGeometry(props.viewport);

  /*
   * In the widget's live preview a site's marker opens nothing (#6859): the
   * preview sits over a board being edited, and the site's page would take
   * the unsaved widgets with it. A list stays on the page, and the names in
   * it are words there (AppLink).
   */
  const isPreview: boolean = useIsDashboardWidgetPreview();

  // The marker whose list is open, by its key: a poll draws the markers anew.
  const [openKey, setOpenKey] = useState<string | null>(null);
  const openMarkerRef: React.MutableRefObject<HTMLElement | null> =
    useRef<HTMLElement | null>(null);
  const openMarker: NetworkMapMarker | undefined = markers.find(
    (marker: NetworkMapMarker): boolean => {
      return marker.key === openKey && marker.sites.length > 1;
    },
  );

  const ink: MapInkPlan = planMapInk({
    positionLineCount: markers.filter((marker: NetworkMapMarker): boolean => {
      return marker.needsLeaderLine;
    }).length,
    labelThreadCount: markers.filter((marker: NetworkMapMarker): boolean => {
      return Boolean(marker.labelPlacement?.leaderLine);
    }).length,
    linkCount: 0,
  });

  const getMarker: (marker: NetworkMapMarker) => ReactElement = (
    marker: NetworkMapMarker,
  ): ReactElement => {
    const isList: boolean = marker.sites.length > 1;
    const [site]: ReadonlyArray<MarkedSite> = marker.sites;
    const route: Route | undefined =
      isPreview || isList || !site ? undefined : props.getSiteRoute(site.id);

    const press: ((element: SVGGElement) => void) | undefined = isList
      ? (element: SVGGElement): void => {
          openMarkerRef.current = element as unknown as HTMLElement;
          setOpenKey(openMarker?.key === marker.key ? null : marker.key);
        }
      : route
        ? (): void => {
            Navigation.navigate(route);
          }
        : undefined;

    return (
      <Tooltip
        key={marker.key}
        richContent={<SiteMarkerCard sites={marker.sites} />}
        interactive={false}
        lazy={true}
        // The marker's own name says the same.
        isTriggerAlreadyDescribed={true}
        isHidden={openMarker?.key === marker.key}
        // Where a press opens nothing, it shows the card: a phone hovers nothing.
        isShownOnPress={!press}
      >
        <g
          data-testid="network-map-widget-marker"
          className="group"
          role={press ? "button" : isPreview ? undefined : "img"}
          /*
           * The keyboard reaches a card a press does not follow too, but not
           * in the preview, where it would be a stop on the way to the
           * settings.
           */
          tabIndex={press || !isPreview ? 0 : undefined}
          aria-label={marker.tooltip}
          aria-haspopup={isList ? "dialog" : undefined}
          aria-expanded={isList ? openMarker?.key === marker.key : undefined}
          style={{ cursor: press ? "pointer" : "default", outline: "none" }}
          onClick={(event: React.MouseEvent<SVGGElement>) => {
            press?.(event.currentTarget);
          }}
          onKeyDown={(event: React.KeyboardEvent<SVGGElement>) => {
            if (press && (event.key === "Enter" || event.key === " ")) {
              event.preventDefault();
              press(event.currentTarget);
            }
          }}
        >
          <MarkerShape marker={marker} scale={scale} />
        </g>
      </Tooltip>
    );
  };

  return (
    <div
      ref={props.setElement}
      className="relative min-h-0 flex-1 overflow-hidden rounded-md border border-gray-100"
    >
      <svg
        /*
         * `group`, not `img`: the markers inside are focusable buttons, and
         * role="img" would hide every one of them from assistive technology
         * along with the rest of the subtree.
         */
        role="group"
        aria-label={props.label}
        viewBox={viewBoxOfViewport(props.viewport)}
        preserveAspectRatio="xMidYMid meet"
        className="absolute inset-0 block h-full w-full"
        // West is on the left in every language, and so a name starts there.
        style={{ direction: "ltr" }}
        data-testid="network-map-widget-svg"
      >
        <MapBackdrop geometry={geometry} scale={scale} />

        <g aria-hidden="true" style={{ pointerEvents: "none" }}>
          {markers
            .filter((marker: NetworkMapMarker): boolean => {
              return marker.needsLeaderLine;
            })
            .map((marker: NetworkMapMarker): ReactElement => {
              return (
                <MarkerThread
                  key={marker.key}
                  marker={marker}
                  ink={positionLineInk(ink.positionLines, "idle")}
                  scale={scale}
                />
              );
            })}
        </g>

        <g>{markers.map(getMarker)}</g>

        {/* Over the markers, and apart from them: a card points at a marker, not at its name. */}
        <g aria-hidden="true" style={{ pointerEvents: "none" }}>
          {markers.map((marker: NetworkMapMarker): ReactElement => {
            return marker.labelPlacement ? (
              <MarkerName
                key={marker.key}
                marker={marker}
                placement={marker.labelPlacement}
                threadInk={labelThreadInk(ink.labelThreads, "idle")}
                scale={scale}
              />
            ) : (
              <React.Fragment key={marker.key}></React.Fragment>
            );
          })}
        </g>
      </svg>

      {openMarker ? (
        <SiteMarkerList
          anchorRef={openMarkerRef}
          sites={openMarker.sites}
          getSiteRoute={props.getSiteRoute}
          onClose={() => {
            setOpenKey(null);
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default NetworkMapWidgetPicture;
