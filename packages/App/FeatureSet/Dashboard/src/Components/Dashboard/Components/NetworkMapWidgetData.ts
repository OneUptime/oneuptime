import {
  clusterCellSize,
  clusterRadius,
  fitViewportToMarkers,
  layoutMapMarkers,
  truncateMarkerLabel,
  resolveMarkerLabels,
  LabelPlacement,
  MapMarker,
  PlacedMapMarker,
  MAX_LABELLED_MARKERS,
} from "../../NetworkSite/SiteMapViewModel";
import {
  MarkedSite,
  SiteHealth,
  SiteHealthCounts,
  compareSiteHealth,
  countHealthOfSites,
  describeHealthCount,
  describeSiteCluster,
  describeSitesHealth,
  healthOfSites,
  siteHealthOf,
} from "../../NetworkSite/SiteHealth";
import {
  GeoCluster,
  GeoClusterPoint,
  clusterPoints,
} from "../../NetworkSite/Geo/GeoClusterUtil";
import {
  ProjectedPoint,
  projectRobinson,
} from "../../NetworkSite/Geo/GeoProjection";
import {
  MapBox,
  MapViewport,
  ViewportPoint,
  countPointsInViewport,
} from "../../NetworkSite/Geo/GeoViewport";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import {
  formatInline,
  getGlobalTranslator,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { translateRecordName } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import {
  getNoStatusYetText,
  getUnnamedSiteText,
} from "./DashboardWidgetFallbackWords";

/*
 * Pure, react-free view-model for the Network Map dashboard widget:
 * narrowing NetworkSite rows into pins, clustering them, and deciding what
 * each marker looks like and says.
 *
 * Kept out of the component for the same reason the Network Map page's
 * geometry is (see NetworkSite/Geo/GeoProjection.ts): the App project does
 * not have `react` on its resolution path, so this logic can only be
 * unit-tested while it stays out of a .tsx file.
 *
 * The widget is NOT the drill-down map from Pages/NetworkSite/NetworkMap. It
 * never navigates a hierarchy, so there are no containers, no derived
 * centroids and no rollups here: every marker stands for one or more real,
 * coordinate-bearing sites, and its color is decided by those sites alone.
 *
 * Everything here is deterministic: same input, same output, no randomness
 * and no clock access.
 *
 * Its words are the reader's (#7520): a site with no name or no status yet,
 * a default status's name, a cluster's tooltip and the coverage line are
 * written with the translator the widget hands in (useTranslator), or the
 * page's when none is given, as a list widget's rows are.
 */

/*
 * Real latitude and longitude ranges. A CSV import that shifts a column by
 * one puts a longitude in the latitude field, and a latitude of 1246.7 would
 * otherwise project to a marker — and a frame fitted around it — somewhere no
 * site is. Same bounds the /network-site/map parser enforces.
 */
const MAX_LATITUDE: number = 90;
const MAX_LONGITUDE: number = 180;

/*
 * A NetworkSite row as the widget's fetch hands it over — every field
 * optional, because ModelAPI returns Postgres NULLs as null and a site that
 * has never been rolled up carries no status at all.
 */
export interface NetworkMapSiteInput {
  id?: string | null | undefined;
  name?: string | null | undefined;
  siteType?: string | null | undefined;
  latitude?: number | null | undefined;
  longitude?: number | null | undefined;
  statusName?: string | null | undefined;
  statusColor?: string | null | undefined;
  statusPriority?: number | null | undefined;
  isOperational?: boolean | null | undefined;
  isOffline?: boolean | null | undefined;
}

// A site the widget can actually draw: identified, named and placeable.
export interface NetworkMapSite {
  id: string;
  name: string;
  siteType: string;
  latitude: number;
  longitude: number;
  statusName: string;
  /*
   * The customer's own color for this status, when they set one. Null means
   * "use the palette" — the health decides instead.
   */
  statusColor: string | null;
  statusPriority: number;
  health: SiteHealth;
}

export interface NetworkMapSitesResult {
  sites: Array<NetworkMapSite>;
  /*
   * Rows that exist but have no place on the map: no coordinates, or
   * coordinates outside the real latitude/longitude ranges. Reported rather
   * than dropped silently — a site missing from the map with nothing saying
   * so is a bug report waiting to happen.
   */
  unplacedCount: number;
}

const asCoordinate: (value: unknown, limit: number) => number | null = (
  value: unknown,
  limit: number,
): number | null => {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return null;
  }
  return value >= -limit && value <= limit ? value : null;
};

const asText: (value: unknown, fallback: string) => string = (
  value: unknown,
  fallback: string,
): string => {
  return typeof value === "string" && value.trim() ? value.trim() : fallback;
};

/**
 * Narrow fetched rows into the sites the widget can draw.
 *
 * A row without an id is dropped outright — it could not be keyed, deduped
 * or linked. A row that has an id but no usable position is counted as
 * unplaced, so the widget can say how much of the network is missing from
 * the picture instead of pretending the map is complete.
 *
 * A site with no name is the reader's "Unnamed site", one with no status
 * yet their "No status yet", and a status a new project starts with
 * ("Operational", "Degraded", "Offline") reads in their words; a name the
 * project gave a site or a status is drawn as written.
 */
export const toNetworkMapSites: (
  rows: Array<NetworkMapSiteInput>,
  translator?: Translator,
) => NetworkMapSitesResult = (
  rows: Array<NetworkMapSiteInput>,
  translator: Translator = getGlobalTranslator(),
): NetworkMapSitesResult => {
  const sites: Array<NetworkMapSite> = [];
  let unplacedCount: number = 0;
  const unnamedSite: string = getUnnamedSiteText(translator);

  for (const row of rows || []) {
    const id: string = asText(row?.id, "");
    if (!id) {
      continue;
    }

    const latitude: number | null = asCoordinate(row?.latitude, MAX_LATITUDE);
    const longitude: number | null = asCoordinate(
      row?.longitude,
      MAX_LONGITUDE,
    );

    if (latitude === null || longitude === null) {
      unplacedCount++;
      continue;
    }

    const statusPriority: unknown = row?.statusPriority;
    const statusName: string = asText(row?.statusName, "");

    sites.push({
      id: id,
      name: asText(row?.name, unnamedSite),
      siteType: asText(row?.siteType, ""),
      latitude: latitude,
      longitude: longitude,
      statusName: statusName
        ? translateRecordName(
            translator,
            StateListType.MonitorStatus,
            statusName,
          )
        : getNoStatusYetText(translator),
      statusColor: asText(row?.statusColor, "") || null,
      statusPriority:
        typeof statusPriority === "number" && Number.isFinite(statusPriority)
          ? statusPriority
          : 0,
      health: siteHealthOf({
        isOperational: row?.isOperational,
        isOffline: row?.isOffline,
      }),
    });
  }

  return { sites: sites, unplacedCount: unplacedCount };
};

/*
 * The most sites the widget will ever ask the server for. One below
 * LIMIT_PER_PROJECT because the fetch deliberately requests one row MORE
 * than the cap, to tell "exactly at the cap" apart from "there is more" —
 * and the server rejects a limit above LIMIT_PER_PROJECT outright.
 */
export const NETWORK_MAP_MAX_SITES_CEILING: number = LIMIT_PER_PROJECT - 1;

/**
 * The row cap to actually fetch with, from whatever the saved widget
 * arguments hold.
 *
 * COERCES rather than type-tests. The settings form renders Max Sites as an
 * `<input type="number">` whose onChange hands back `e.target.value` — a
 * STRING — and the arguments form copies those values into the component
 * verbatim. A `typeof === "number"` guard therefore ignores the number the
 * user just typed and silently keeps the default, which is the one failure
 * a settings field must never have.
 */
export const resolveNetworkMapMaxSites: (
  value: unknown,
  fallback: number,
) => number = (value: unknown, fallback: number): number => {
  const parsed: number = Number(
    typeof value === "string" ? value.trim() : value,
  );

  /*
   * An empty string coerces to 0 through Number(), and a cleared field is
   * "use the default", not "draw nothing" — so anything below 1 falls back.
   */
  if (!Number.isFinite(parsed) || parsed < 1) {
    return fallback;
  }

  return Math.min(Math.floor(parsed), NETWORK_MAP_MAX_SITES_CEILING);
};

/*
 * One marker of the widget, drawn by the page's own pieces (SiteMapMarks).
 *
 * How the sites it stands for are together is all it is colored by
 * (SITE_HEALTH_COLORS), one site or many: never the project's status color.
 * A project can name a status anything and color it anything, so painting
 * one site's own hex would mean the same status is one color alone and
 * another inside a cluster — and a third on the Network Map page. The legend
 * under the map only tells the truth if every marker obeys it.
 */
export interface NetworkMapMarker extends PlacedMapMarker {
  // Where its name goes; null when it draws none.
  labelPlacement: LabelPlacement | null;
}

const markedSiteOf: (site: NetworkMapSite) => MarkedSite = (
  site: NetworkMapSite,
): MarkedSite => {
  return {
    id: site.id,
    name: site.name,
    health: site.health,
    status: site.statusName,
    detail: site.siteType,
  };
};

/*
 * What a marker is to a screen reader, in the reader's words, its facts set
 * apart as their language does ("·", "•" in Persian): a site's name, type
 * and status, or how many sites there are, how they are and which. Under the
 * pointer the same is a card (SiteMarkerCard).
 */
const describeMarker: (
  sites: ReadonlyArray<MarkedSite>,
  translator: Translator,
) => string = (
  sites: ReadonlyArray<MarkedSite>,
  translator: Translator,
): string => {
  const [site]: ReadonlyArray<MarkedSite> = sites;
  if (site && sites.length === 1) {
    return formatInline(
      [site.name, site.detail, site.status].filter((part: string): boolean => {
        return Boolean(part);
      }),
      translator,
    );
  }

  return formatInline(describeSiteCluster(sites, translator), translator);
};

export interface PlaceNetworkMapMarkersInput {
  sites: Array<NetworkMapSite>;
  /*
   * How many screen units one unit of the world takes in it (mapScale). What
   * shares a marker, what covers what and which name fits are questions of
   * the screen, not of the world.
   */
  scale: number;
  /*
   * Whether the widget wants names by its markers at all. Even when it does,
   * a name that cannot be placed clear of its neighbours is dropped (see
   * below), and they all come off past MAX_LABELLED_MARKERS. The marker's
   * card still gives every one.
   */
  showLabels: boolean;
  // The reader's words: the page's when left out.
  translator?: Translator | undefined;
}

/**
 * Turn sites into markers, each where it is drawn.
 *
 * Output order is paint order, and it is deterministic: markers are sorted
 * by descending count with the key as the tie-break.
 *
 * Sites near each other share a marker. Two markers that would still cover
 * each other are moved apart, each with a thread back to where it belongs,
 * as on the page: nobody can zoom a widget in to get at the one below.
 */
const placeNetworkMapMarkers: (
  input: PlaceNetworkMapMarkersInput,
) => Array<PlacedMapMarker> = (
  input: PlaceNetworkMapMarkersInput,
): Array<PlacedMapMarker> => {
  const translator: Translator = input.translator || getGlobalTranslator();
  const siteById: Map<string, NetworkMapSite> = new Map<
    string,
    NetworkMapSite
  >();
  const pins: Array<GeoClusterPoint> = [];

  for (const site of input.sites) {
    siteById.set(site.id, site);

    const point: ProjectedPoint = projectRobinson(
      site.latitude,
      site.longitude,
    );

    pins.push({
      id: site.id,
      x: point[0],
      y: point[1],
      statusPriority: site.statusPriority,
      count: 1,
    });
  }

  /*
   * Sorted by id before clustering, not for tidiness: clusterPoints averages
   * member positions by accumulating them in INPUT order, and IEEE-754
   * addition is not associative. Three sites in one cell arriving in a
   * different order would otherwise produce a cluster centre differing in
   * the last bits — and the widget refetches on a timer, so the row order
   * really does vary between renders.
   */
  pins.sort((a: GeoClusterPoint, b: GeoClusterPoint): number => {
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  });

  const clusters: Array<GeoCluster> = clusterPoints(
    pins,
    clusterCellSize(input.scale),
  );

  /*
   * The label budget counts markers that COULD carry a name — only a cluster
   * of exactly one site does — rather than all markers. Counting every
   * marker meant an estate of fifty paired sites and three lone ones drew no
   * names at all, because fifty-three markers cleared the threshold while
   * only three of them were ever going to be labelled.
   */
  const labellableCount: number = clusters.filter(
    (cluster: GeoCluster): boolean => {
      return cluster.ids.length === 1;
    },
  ).length;
  const showLabels: boolean =
    input.showLabels && labellableCount <= MAX_LABELLED_MARKERS;

  const markers: Array<MapMarker> = clusters.map(
    (cluster: GeoCluster): MapMarker => {
      const members: Array<MarkedSite> = cluster.ids
        .map((id: string): NetworkMapSite | undefined => {
          return siteById.get(id);
        })
        .filter((site: NetworkMapSite | undefined): site is NetworkMapSite => {
          return site !== undefined;
        })
        .map(markedSiteOf)
        .sort(compareSiteHealth);

      const single: MarkedSite | undefined =
        members.length === 1 ? members[0] : undefined;

      return {
        /*
         * Keyed by its lowest member id — clusterPoints sorts ids
         * lexicographically, and a site belongs to exactly one cluster, so
         * this is both stable and unique. The cluster's centre must NOT be
         * in the key: it is a floating-point mean, so it would change in the
         * last bits with row order and remount every marker on a poll.
         */
        key: cluster.ids[0] as string,
        x: cluster.x,
        y: cluster.y,
        ids: cluster.ids,
        sites: members,
        count: cluster.totalCount,
        screenRadius: clusterRadius(cluster.totalCount),
        health: healthOfSites(countHealthOfSites(members)),
        // The widget draws no levels of the hierarchy, only places.
        isContainer: false,
        isApproximate: false,
        label: showLabels && single ? truncateMarkerLabel(single.name) : "",
        tooltip: describeMarker(members, translator),
      };
    },
  );

  markers.sort((a: MapMarker, b: MapMarker): number => {
    if (a.count !== b.count) {
      return b.count - a.count;
    }
    return a.key < b.key ? -1 : a.key > b.key ? 1 : 0;
  });

  return layoutMapMarkers(markers, input.scale);
};

export interface BuildNetworkMapMarkersInput
  extends PlaceNetworkMapMarkersInput {
  // The frame the map draws, which no name may cross.
  viewport: MapViewport;
}

/**
 * Turn sites into drawable markers with their names.
 *
 * Names are placed greedily in paint order — biggest marker first, since
 * that is the one a reader is most likely to be looking for — spiralling
 * outwards from the marker until a position is clear of every name already
 * placed and of every other marker. A name pushed off its marker keeps a
 * thread back to it; a name with nowhere to go at all is DROPPED rather than
 * stacked on something, because an overlapped label is unreadable and it
 * hides its neighbour. See resolveMarkerLabels.
 */
export const buildNetworkMapMarkers: (
  input: BuildNetworkMapMarkersInput,
) => Array<NetworkMapMarker> = (
  input: BuildNetworkMapMarkersInput,
): Array<NetworkMapMarker> => {
  const placed: Array<PlacedMapMarker> = placeNetworkMapMarkers(input);

  const placements: Map<string, LabelPlacement> = resolveMarkerLabels(
    placed,
    input.scale,
    /*
     * Threads on, explicitly. The Network Map PAGE turns them off above its
     * unit level, where a name stands for a whole region and thirty threads
     * make a web (#3372) — but this widget has no levels: it draws one
     * marker per site and names only the markers that stand for exactly one
     * of them, which is the same thing a unit marker is. A name pushed clear
     * of a crowded city here is still pointing at one site, so it is worth
     * the line.
     */
    { allowLabelThreads: true, frame: input.viewport, isFrameFixed: true },
  );

  return placed.map((marker: PlacedMapMarker): NetworkMapMarker => {
    return {
      ...marker,
      labelPlacement: placements.get(marker.key) || null,
    };
  });
};

/**
 * What is wrong with the drawn sites, the worst first: "1 offline", "2
 * degraded". None with nothing wrong. A narrow widget has room for the first
 * alone.
 */
export const describeNetworkMapTroubles: (
  sites: Array<NetworkMapSite>,
  translator?: Translator,
) => Array<string> = (
  sites: Array<NetworkMapSite>,
  translator: Translator = getGlobalTranslator(),
): Array<string> => {
  const counts: SiteHealthCounts = countHealthOfSites(sites);

  return (["offline", "degraded"] as Array<SiteHealth>)
    .filter((health: SiteHealth): boolean => {
      return counts[health] > 0;
    })
    .map((health: SiteHealth): string => {
      return describeHealthCount(health, counts[health], translator);
    });
};

/**
 * How the drawn sites are doing, counted rather than colored: "1 offline ·
 * 2 degraded". The widget prints this above the map so a reader who cannot
 * pick a two-pixel red dot out of two hundred green ones still learns that
 * one is red. With nothing wrong it is the number of sites, which the line
 * under the map gives either way.
 */
export const describeNetworkMapHealth: (
  sites: Array<NetworkMapSite>,
  translator?: Translator,
) => string = (
  sites: Array<NetworkMapSite>,
  translator: Translator = getGlobalTranslator(),
): string => {
  const troubles: Array<string> = describeNetworkMapTroubles(sites, translator);

  return troubles.length > 0
    ? formatInline(troubles, translator)
    : translator.translatePlural(
        { one: "{{count}} site", other: "{{count}} sites" },
        sites.length,
      );
};

/** What a screen reader is told the map is, in place of its picture. */
export const describeNetworkMap: (
  sites: Array<NetworkMapSite>,
  translator?: Translator,
) => string = (
  sites: Array<NetworkMapSite>,
  translator: Translator = getGlobalTranslator(),
): string => {
  return translator.translatePlural(
    {
      one: "World map of {{count}} network site: {{health}}",
      other: "World map of {{count}} network sites: {{health}}",
    },
    sites.length,
    {
      health: formatInline(
        describeSitesHealth(countHealthOfSites(sites), translator),
        translator,
      ),
    },
  );
};

export interface NetworkMapCoverageInput {
  // Sites the widget drew.
  siteCount: number;
  // How many of them the current frame is holding.
  inViewCount: number;
  // Sites that exist but have no usable coordinates.
  unplacedCount: number;
  /*
   * The fetch came back at the row cap, so there may be sites the widget
   * never saw. Saying nothing here would make a truncated map look complete.
   */
  isTruncated: boolean;
}

/**
 * The map's coverage line: how much of the network this frame is holding,
 * and what it is not showing.
 *
 * A count that quietly shrinks as somebody zooms reads as sites
 * disappearing, so once the frame stops holding everything the line says
 * what it does hold.
 *
 * Each fact is a sentence of its own in the reader's language, its counts
 * in their digits and plural forms, and the facts are set apart as their
 * language sets them (formatInline): "3 of 12 sites in view · 4 without
 * coordinates" in English, as it always read.
 */
export const describeNetworkMapCoverage: (
  input: NetworkMapCoverageInput,
  translator?: Translator,
) => string = (
  input: NetworkMapCoverageInput,
  translator: Translator = getGlobalTranslator(),
): string => {
  const parts: Array<string> = [];

  if (input.inViewCount < input.siteCount) {
    parts.push(
      translator.translatePlural(
        {
          one: "{{inView}} of {{count}} site in view",
          other: "{{inView}} of {{count}} sites in view",
        },
        input.siteCount,
        { inView: translator.formatNumber(input.inViewCount) },
      ),
    );
  } else {
    parts.push(
      translator.translatePlural(
        { one: "{{count}} site mapped", other: "{{count}} sites mapped" },
        input.siteCount,
      ),
    );
  }

  if (input.unplacedCount > 0) {
    parts.push(
      translator.translatePlural(
        {
          one: "{{count}} without coordinates",
          other: "{{count}} without coordinates",
        },
        input.unplacedCount,
      ),
    );
  }

  if (input.isTruncated) {
    parts.push(translator.translateText("more sites not shown") as string);
  }

  return formatInline(parts, translator);
};

/**
 * The frame the widget opens on: fitted to the sites it drew with room for
 * every marker, or the whole world when it drew none, in the shape of the box
 * it is drawn in.
 *
 * A dashboard tile has no drill state and no viewport controls to recover
 * from a bad opening frame, so this runs on every render of the site set
 * rather than once — the map always opens on the data it is showing.
 */
export const fitNetworkMapViewport: (
  sites: Array<NetworkMapSite>,
  box?: MapBox | null | undefined,
) => MapViewport = (
  sites: Array<NetworkMapSite>,
  box?: MapBox | null | undefined,
): MapViewport => {
  return fitViewportToMarkers({
    points: networkMapPoints(sites),
    box: box,
    markersAt: (scale: number): Array<PlacedMapMarker> => {
      return placeNetworkMapMarkers({
        sites: sites,
        scale: scale,
        showLabels: false,
      });
    },
  });
};

/** Projected positions of these sites, in viewBox units. */
export const networkMapPoints: (
  sites: Array<NetworkMapSite>,
) => Array<ViewportPoint> = (
  sites: Array<NetworkMapSite>,
): Array<ViewportPoint> => {
  return sites.map((site: NetworkMapSite): ViewportPoint => {
    const point: ProjectedPoint = projectRobinson(
      site.latitude,
      site.longitude,
    );
    return { x: point[0], y: point[1] };
  });
};

/** How many of these sites the given frame is holding. */
export const countNetworkMapSitesInViewport: (
  sites: Array<NetworkMapSite>,
  viewport: MapViewport,
) => number = (sites: Array<NetworkMapSite>, viewport: MapViewport): number => {
  return countPointsInViewport(networkMapPoints(sites), viewport);
};
