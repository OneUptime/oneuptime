import { ProjectedPoint, projectRobinson } from "./Geo/GeoProjection";
import {
  formatReaderFigure,
  formatReaderNumber,
} from "Common/Types/DateLanguage";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import {
  MapBox,
  MapViewport,
  ViewportPoint,
  clampViewport,
  fitViewportToPoints,
  mapScale,
} from "./Geo/GeoViewport";
import {
  GeoCluster,
  GeoClusterPoint,
  clusterPoints,
} from "./Geo/GeoClusterUtil";
import {
  CollidableMarker,
  MarkerPlacement,
  resolveMarkerCollisions,
} from "./Geo/MarkerLayout";
import { describeSiteContents } from "./SiteContents";
import { MapLinkView, MapSiteView, SiteMapMode } from "./SiteHierarchyTypes";
import {
  MarkedSite,
  SiteHealth,
  compareSiteHealth,
  countHealthOfSites,
  describeSiteCluster,
  describeSiteHealth,
  describeUnitsHealth,
  healthOfSites,
  healthOfUnits,
  siteHealthOf,
  unitHealthCounts,
} from "./SiteHealth";
import {
  translatePlural,
  translateTemplate,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * Pure, react-free view-model for the SiteGeoMap component: projecting map
 * sites into pins, and sizing and describing the markers. How a site, or
 * several, are and the color of that is SiteHealth's to say.
 *
 * Kept out of the component so the logic can be imported (and unit-tested)
 * in a plain Node/TypeScript environment — see Geo/GeoProjection.ts for
 * why. Everything here is deterministic: same input, same output, no
 * randomness and no clock access.
 */

// The subset of a /network-site/map row the pin builder needs.
export interface PinnableSite {
  id: string;
  latitude: number;
  longitude: number;
  statusPriority: number;
  /*
   * How many underlying sites this row stands for. A grouped marker is one
   * row that represents a whole region, so the cluster it seeds has to
   * carry that weight rather than counting as a single site.
   */
  count?: number | undefined;
}

export interface BuildPinsResult {
  // Projected pins in input order, ready for GeoClusterUtil.clusterPoints.
  pins: Array<GeoClusterPoint>;
  /*
   * Sites that could not be placed on the map at all — coordinates that are
   * not finite numbers. Every real location on Earth has a place on this
   * projection, so this only ever catches corrupt data.
   */
  unmappableCount: number;
}

/**
 * Project each site into the world viewBox. Robinson places every finite
 * coordinate, so a site is only unmappable when its coordinates are not
 * finite numbers — whether it is currently inside the visible frame is a
 * viewport question, not a projection one (see Geo/GeoViewport.ts).
 */
export const buildPins: (sites: Array<PinnableSite>) => BuildPinsResult = (
  sites: Array<PinnableSite>,
): BuildPinsResult => {
  const pins: Array<GeoClusterPoint> = [];
  let unmappableCount: number = 0;

  for (const site of sites) {
    if (!Number.isFinite(site.latitude) || !Number.isFinite(site.longitude)) {
      unmappableCount++;
      continue;
    }

    const point: ProjectedPoint = projectRobinson(
      site.latitude,
      site.longitude,
    );

    pins.push({
      id: site.id,
      x: point[0],
      y: point[1],
      statusPriority: Number.isFinite(site.statusPriority)
        ? site.statusPriority
        : 0,
      count:
        typeof site.count === "number" &&
        Number.isFinite(site.count) &&
        site.count > 0
          ? Math.round(site.count)
          : 1,
    });
  }

  return { pins, unmappableCount };
};

/*
 * A zoom that can be divided by and multiplied with: a marker or a name is
 * better placed at the wrong magnification than not placed at all.
 */
const safeMapZoom: (zoom: number) => number = (zoom: number): number => {
  return Number.isFinite(zoom) && zoom > 0 ? zoom : 1;
};

/*
 * Everything below that is a size - of a marker, a name, a line, the gaps
 * between them - is in screen units, which are the same number of pixels in
 * every box a map is drawn in (SCREEN_UNIT_PX). Where a function takes the
 * `zoom`, it is how many screen units one unit of the world takes: mapScale.
 *
 * The smallest marker is deliberately generous: a smaller dot reads as a
 * speck rather than a site.
 */
export const MIN_CLUSTER_RADIUS: number = 7;
export const MAX_CLUSTER_RADIUS: number = 22;

/**
 * Marker radius for a cluster: sqrt scaling (area tracks count) from
 * MIN_CLUSTER_RADIUS at a single site, clamped to MAX_CLUSTER_RADIUS.
 * Non-finite or sub-1 counts render at the minimum.
 */
export const clusterRadius: (totalCount: number) => number = (
  totalCount: number,
): number => {
  const count: number =
    Number.isFinite(totalCount) && totalCount > 1 ? totalCount : 1;
  const radius: number = MIN_CLUSTER_RADIUS * Math.sqrt(count);
  return Math.min(MAX_CLUSTER_RADIUS, Math.max(MIN_CLUSTER_RADIUS, radius));
};

// Sites closer together than this on screen share a marker.
export const CLUSTER_CELL_SIZE: number = 28;

/**
 * The size of a cluster's cell in units of the world.
 *
 * This is what makes zoom mean something: the cell is a constant distance ON
 * SCREEN, so it covers less and less of the world as the map zooms in, and a
 * cluster of nearby sites breaks apart into individual markers instead of
 * staying one lump at every zoom.
 */
export const clusterCellSize: (zoom: number) => number = (
  zoom: number,
): number => {
  return CLUSTER_CELL_SIZE / safeMapZoom(zoom);
};

// The subset of a map row that decides where a marker is drawn.
export interface FingerprintableSite {
  id: string;
  latitude: number;
  longitude: number;
}

/**
 * Order-independent identity of the pin geometry a map is drawing: which
 * sites are on it and where each one sits.
 *
 * The background poll rebuilds the sites array every minute, so array
 * identity says nothing about whether the map actually changed. SiteGeoMap
 * keys its "this popover is anchored to a cluster that no longer exists"
 * reset on this instead. Status is deliberately excluded — a site going
 * down recolors its marker but does not move it, so it must not close a
 * popover the user is reading.
 */
export const mapPinFingerprint: (
  sites: Array<FingerprintableSite>,
) => string = (sites: Array<FingerprintableSite>): string => {
  return sites
    .map((site: FingerprintableSite): string => {
      return `${site.id}:${site.latitude}:${site.longitude}`;
    })
    .sort()
    .join("|");
};

/**
 * "99.9%" with exactly one decimal, as the reader's language writes it
 * ("99,9 %" in German, "۹۹٫۹٪" in Persian), or an em-dash when there is no
 * uptime number to show (null/undefined/non-finite).
 */
export const formatUptimePercent: (
  uptimePercent: number | null | undefined,
) => string = (uptimePercent: number | null | undefined): string => {
  if (
    uptimePercent === null ||
    uptimePercent === undefined ||
    !Number.isFinite(uptimePercent)
  ) {
    return EMPTY_VALUE_MARK;
  }
  return formatReaderFigure(uptimePercent, { decimals: 1, isPercent: true });
};

/*
 * ── Hierarchy markers ──────────────────────────────────────────────────
 *
 * The map draws one marker per CHILD of the level in view, so a marker
 * stands for a region, a market or a store — something the customer named —
 * rather than for however many pins fell in one grid cell. Everything that
 * decides what a marker looks like lives here, in plain functions over
 * plain data, so the component is left with nothing but drawing.
 */

/**
 * How one grouped marker is: a container with units in it by those units,
 * as its card says it (so a region 3% down is amber, not the same red as one
 * that is entirely dark), and anything else by its own reported health.
 */
export const markerHealthForSite: (site: MapSiteView) => SiteHealth = (
  site: MapSiteView,
): SiteHealth => {
  return site.isContainer && site.totalUnits > 0
    ? healthOfUnits(unitHealthCounts(site))
    : siteHealthOf(site);
};

/**
 * The figure printed inside a grouped marker: how many units are under it,
 * or — for a level that has no unit-level descendants yet — how many sites
 * are. 1 means there is nothing to count, and the marker draws as a plain
 * pin with no number in it.
 */
export const markerCountForSite: (site: MapSiteView) => number = (
  site: MapSiteView,
): number => {
  if (site.totalUnits > 0) {
    return site.totalUnits;
  }
  return site.childSiteCount > 0 ? site.childSiteCount : 1;
};

/*
 * The fallback name for a level whose children are of mixed types. Site
 * types are per-project rows, so there is no safe generic to borrow from
 * one of them.
 */
export const GENERIC_SITE_TYPE_LABEL: string = "site";

/**
 * Whether a level's children go by that fallback, OneUptime's own word,
 * rather than by a site type the customer wrote. OneUptime's word is
 * translated; the customer's is drawn as they wrote it, in every language.
 */
export const isGenericSiteTypeLabel: (label: string) => boolean = (
  label: string,
): boolean => {
  return label.trim().toLowerCase() === GENERIC_SITE_TYPE_LABEL;
};

const CONSONANT_Y_ENDING: RegExp = new RegExp("[^aeiou]y$");
const SIBILANT_ENDING: RegExp = new RegExp("(s|x|z|ch|sh)$");

/**
 * Plural of a site-type name the CUSTOMER wrote.
 *
 * Site types are free text on a per-project row, so the naive "+ s" that is
 * fine for the hardcoded English nouns elsewhere in this file produces
 * "Facilitys", "Branchs" and "Franchise Unitss" on a real customer's map.
 * This handles the endings that actually show up in franchise estates, and
 * leaves a name that is already plural alone.
 */
export const pluralizeSiteType: (word: string) => string = (
  word: string,
): string => {
  const trimmed: string = word.trim();
  if (!trimmed) {
    return trimmed;
  }
  const lower: string = trimmed.toLowerCase();

  /*
   * Already plural — "Units", "Premises". The exclusions are the singulars
   * that merely end in s: "Business", "Campus", "Chassis".
   */
  if (
    lower.endsWith("s") &&
    !lower.endsWith("ss") &&
    !lower.endsWith("us") &&
    !lower.endsWith("is")
  ) {
    return trimmed;
  }
  // Consonant + y → -ies: "Facility", "Territory".
  if (CONSONANT_Y_ENDING.test(lower)) {
    return `${trimmed.slice(0, -1)}ies`;
  }
  // Sibilant endings take -es: "Business", "Branch", "Box", "Dish".
  if (SIBILANT_ENDING.test(lower)) {
    return `${trimmed}es`;
  }
  return `${trimmed}s`;
};

/**
 * What to call the children of the level in view, in the customer's own
 * words: the shared site-type name when they all agree ("Region",
 * "Market", "Store"), and a plain "site" when the level mixes types.
 *
 * The map must never invent vocabulary. A customer who renamed "Unit" to
 * "Restaurant" should read "12 restaurants on the map", and a customer
 * whose top level holds both regions and a stray unit should read "sites"
 * rather than have one of the two names put in their mouth.
 */
export const childTypeLabelFor: (
  sites: Array<{ siteType: string }>,
) => string = (sites: Array<{ siteType: string }>): string => {
  let label: string | null = null;
  for (const site of sites) {
    const siteType: string = (site.siteType || "").trim();
    if (!siteType) {
      return GENERIC_SITE_TYPE_LABEL;
    }
    if (label === null) {
      label = siteType;
      continue;
    }
    if (label.toLowerCase() !== siteType.toLowerCase()) {
      return GENERIC_SITE_TYPE_LABEL;
    }
  }
  return label === null ? GENERIC_SITE_TYPE_LABEL : label;
};

/**
 * Whether the level in view is the deepest one the map can draw — every one
 * of its children is a unit, so there is nothing left below to drill into.
 *
 * Read off the isUnitLevel FLAG, never off the type's name: site types are
 * per-project rows a customer can rename to "Store" or "Restaurant" at will,
 * and the flag is the only thing that survives that (see
 * SiteHierarchyTypes.ts). A level that mixes units with containers is not
 * the unit level: something on it still opens another map.
 *
 * Feed it the level's UNFILTERED child list, the same list childTypeLabelFor
 * is given and for the same reason. What a level IS does not change because
 * somebody typed three letters into the search box, and a map whose lines
 * appeared and vanished as you type would read as a rendering fault.
 *
 * An empty level is not the unit level. It has no children to be units, and
 * "the deepest level" is a claim about children that are there.
 *
 * ALL rather than ANY, and the cost of that is real: a market holding a
 * dozen units in one retail park plus one depot modelled as a container is
 * not the unit level, so those units lose the pushed names the threads paid
 * for. It is still the right rule. The alternative — deciding per MARKER, so
 * a unit keeps its thread wherever it sits — was measured on the shape
 * #3372 actually reports: a top level of a few regions plus thirty flagship
 * stores attached straight to the root draws a dozen threads across a world
 * map under that rule and none under this one. Whether a map can afford
 * threads is a property of the MAP, not of what one marker stands for, and
 * the level is the only thing on hand that says so.
 *
 * What the mixed level loses is bounded and recoverable: the names go into
 * the hover tooltip and the card list beside the map, and zooming in seats
 * them back against their markers, threadless, one by one.
 */
export const isUnitLevelFor: (
  sites: Array<{ isUnitLevel: boolean }>,
) => boolean = (sites: Array<{ isUnitLevel: boolean }>): boolean => {
  if (sites.length === 0) {
    return false;
  }
  for (const site of sites) {
    if (!site.isUnitLevel) {
      return false;
    }
  }
  return true;
};

/**
 * Whether drilling into a site opens its devices (the site's device
 * topology) rather than a map of the sites beneath it.
 *
 * A unit-level site always does: its type says it holds devices, not more
 * sites. So does any other site that has no sites under it but has devices
 * of its own - an office or a data center modelled with a type that is not
 * unit level. Before, such a site opened on "No child sites here yet" with
 * its devices nowhere on the page, which is the opposite of what someone
 * clicking a site with devices in it wants. A site with neither children
 * nor devices keeps the container view, whose empty state says sites and
 * devices added under it will appear there.
 */
export const opensDeviceTopology: (site: {
  isUnitLevel: boolean;
  childSiteCount: number;
  ownDeviceCount: number;
}) => boolean = (site: {
  isUnitLevel: boolean;
  childSiteCount: number;
  ownDeviceCount: number;
}): boolean => {
  if (site.isUnitLevel) {
    return true;
  }

  return site.childSiteCount === 0 && site.ownDeviceCount > 0;
};

/**
 * The map's coverage line: how much of the network the frame is holding.
 *
 * A count that quietly shrinks as somebody zooms reads as sites
 * disappearing, so once the frame stops holding everything the line says
 * what it does hold. In grouped mode it counts the LEVEL's children by
 * their own type name — counting them as "sites" would be the same
 * category error the flat map made, one marker standing for a thousand
 * stores while the footer calls it one site.
 */
export const describeMapCoverage: (input: {
  mode: SiteMapMode;
  markerCount: number;
  inViewCount: number;
  siteCount: number;
  childTypeLabel: string;
}) => string = (input: {
  mode: SiteMapMode;
  markerCount: number;
  inViewCount: number;
  siteCount: number;
  childTypeLabel: string;
}): string => {
  if (input.mode === "all") {
    return input.inViewCount < input.siteCount
      ? translatePlural(
          {
            one: "{{inView}} of {{count}} site in view",
            other: "{{inView}} of {{count}} sites in view",
          },
          input.siteCount,
          { inView: formatReaderNumber(input.inViewCount) },
        )
      : translatePlural(
          { one: "{{count}} site mapped", other: "{{count}} sites mapped" },
          input.siteCount,
        );
  }
  const noun: string = input.childTypeLabel || GENERIC_SITE_TYPE_LABEL;
  if (isGenericSiteTypeLabel(noun)) {
    return input.inViewCount < input.markerCount
      ? translatePlural(
          {
            one: "{{inView}} of {{count}} site in view",
            other: "{{inView}} of {{count}} sites in view",
          },
          input.markerCount,
          { inView: formatReaderNumber(input.inViewCount) },
        )
      : translatePlural(
          {
            one: "{{count}} site on the map",
            other: "{{count}} sites on the map",
          },
          input.markerCount,
        );
  }
  // The project's own site type, as data: "3 regions on the map".
  const counted: string =
    input.markerCount === 1
      ? noun.toLowerCase()
      : pluralizeSiteType(noun).toLowerCase();
  if (input.inViewCount < input.markerCount) {
    return translateTemplate("{{inView}} of {{count}} {{siteType}} in view", {
      inView: formatReaderNumber(input.inViewCount),
      count: formatReaderNumber(input.markerCount),
      siteType: counted,
    });
  }
  return translateTemplate("{{count}} {{siteType}} on the map", {
    count: formatReaderNumber(input.markerCount),
    siteType: counted,
  });
};

/**
 * What a marker stands for, said over the map. It must not contradict the key
 * under it: on a level that holds groups of sites beside single ones, no
 * marker may be promised to be one site.
 */
export const describeMapMarkers: (input: {
  mode: SiteMapMode;
  childTypeLabel: string;
  markers: ReadonlyArray<{ isContainer: boolean }>;
}) => string = (input: {
  mode: SiteMapMode;
  childTypeLabel: string;
  markers: ReadonlyArray<{ isContainer: boolean }>;
}): string => {
  if (input.mode === "all") {
    return translateTemplate(
      "Each marker is one site. Nearby sites share a marker; zoom in to separate them.",
    );
  }
  if (!isGenericSiteTypeLabel(input.childTypeLabel)) {
    return translateTemplate(
      "Each marker is one {{siteType}} — click to open it.",
      { siteType: input.childTypeLabel.toLowerCase() },
    );
  }
  const hasGroup: boolean = input.markers.some(
    (marker: { isContainer: boolean }): boolean => {
      return marker.isContainer;
    },
  );
  return hasGroup
    ? translateTemplate(
        "Each marker is one site or a group of sites — click to open it.",
      )
    : translateTemplate("Each marker is one site — click to open it.");
};

/**
 * What a marker says of its health, in the same shape the card uses: a
 * healthy thing counts what is up, an unhealthy one counts what is not.
 */
export const describeMarkerHealth: (site: MapSiteView) => Array<string> = (
  site: MapSiteView,
): Array<string> => {
  return site.isContainer && site.totalUnits > 0
    ? describeUnitsHealth(unitHealthCounts(site))
    : [describeSiteHealth(siteHealthOf(site))];
};

/**
 * Hover/accessible text for one grouped marker: what it is, how it is
 * doing, how big it is, and — when the position was inferred rather than
 * given — that the map is only approximately right about where it sits.
 */
export const describeMarkerSite: (site: MapSiteView) => string = (
  site: MapSiteView,
): string => {
  const parts: Array<string> = [
    `${site.name} — ${site.siteType}`,
    ...describeMarkerHealth(site),
  ];
  if (site.isContainer && site.childSiteCount > 0) {
    parts.push(
      translatePlural(
        { one: "{{count}} site", other: "{{count}} sites" },
        site.childSiteCount,
      ),
    );
  }
  parts.push(...describeSiteContents(site));
  if (site.isDerivedLocation) {
    parts.push(
      site.locatedDescendantCount > 0
        ? translatePlural(
            {
              one: "centered on {{count}} located site",
              other: "centered on {{count}} located sites",
            },
            site.locatedDescendantCount,
          )
        : translateTemplate("approximate location"),
    );
  }
  return parts.join(" · ");
};

/*
 * Grouped marker sizing, in the units clusterRadius returns, so the two
 * modes draw at a comparable weight.
 *
 * The size is RELATIVE to the biggest marker on screen rather than
 * absolute. A franchise where every region holds 60-110 units would
 * otherwise saturate the absolute sqrt scale and render thirteen identical
 * maximum-size discs, throwing away the one thing size is for. Scaling to
 * the largest keeps the comparison alive at any estate size, and sqrt keeps
 * AREA proportional to the count so the reading stays honest.
 */
export const groupedMarkerRadius: (
  count: number,
  maxCount: number,
) => number = (count: number, maxCount: number): number => {
  const safeCount: number = Number.isFinite(count) && count > 1 ? count : 1;
  const safeMax: number =
    Number.isFinite(maxCount) && maxCount > 1 ? maxCount : 1;
  if (safeMax <= 1) {
    return MIN_CLUSTER_RADIUS;
  }
  const fraction: number = Math.sqrt(Math.min(safeCount, safeMax) / safeMax);
  return (
    MIN_CLUSTER_RADIUS + (MAX_CLUSTER_RADIUS - MIN_CLUSTER_RADIUS) * fraction
  );
};

/*
 * A container is drawn as a SQUARE rather than a disc — same shape as the
 * card it opens into — and a square of side 2r covers a good deal more ink
 * than a circle of radius r, so the side is pulled in to keep the two shapes
 * reading at one weight.
 *
 * One constant, because three different pieces of geometry have to agree on
 * it: the square SiteGeoMap draws, the box a label has to clear, and the
 * circle the collision layout keeps clear around it.
 */
export const CONTAINER_SIDE_FACTOR: number = 1.78;

/*
 * The radius of the circle that CONTAINS that square — half its diagonal.
 * Collision uses it so two containers cannot be pushed together corner to
 * corner, which is the one direction a side-length comparison misses.
 */
export const CONTAINER_COLLISION_FACTOR: number =
  (CONTAINER_SIDE_FACTOR / 2) * Math.SQRT2;

/*
 * Past this many markers the name labels come off: they would overlap into
 * an unreadable mat, and the hover tooltip still names every one. Levels
 * with this many children are rare — it is the deep, unit-heavy levels that
 * get busy, and those are exactly the ones whose markers are single stores.
 */
export const MAX_LABELLED_MARKERS: number = 48;

/*
 * Names are free text. Past this many characters a label spans further than
 * the markers either side of it; the full name stays in the tooltip and in
 * the marker's accessible name.
 */
export const MAX_MARKER_LABEL_CHARS: number = 22;

/**
 * Shorten a marker's label to something that fits under a marker.
 */
export const truncateMarkerLabel: (value: string) => string = (
  value: string,
): string => {
  /*
   * Trimmed first. A site named entirely of spaces is not a name, and an
   * untrimmed one is TRUTHY: it would be handed to the placement pass, take
   * a reserved box away from a marker with a real name, and then draw
   * nothing in it — a hole in the layout that nothing on screen accounts for.
   */
  const name: string = value.trim();
  if (name.length <= MAX_MARKER_LABEL_CHARS) {
    return name;
  }
  return `${name.slice(0, MAX_MARKER_LABEL_CHARS - 1).trimEnd()}…`;
};

/*
 * Label geometry, in screen units — the same units screenRadius is in.
 *
 * The character width approximates a 600-weight Inter glyph at
 * LABEL_FONT_SIZE. Measured over a spread of real site names, Inter averages
 * 5.31 units per character at weight 600 and 5.20 at 400, so 5.6 carries
 * roughly five percent of slack over the weight the maps actually paint. It
 * only has to be close enough to decide overlap.
 *
 * That slack is the contract, and it runs ONE WAY. A renderer may paint a
 * name lighter or smaller than this was measured for and the reservation
 * still holds — it simply reserved more than it needed. Painting it heavier
 * or larger draws outside the box the collision pass approved, and an
 * overlap the pass approved looks deliberate rather than crowded. Both maps
 * therefore paint LABEL_FONT_SIZE at weight 600, and the two invariant
 * suites pin them there.
 */
export const LABEL_FONT_SIZE: number = 10;
const LABEL_CHAR_WIDTH: number = 5.6;
const LABEL_HEIGHT: number = 12;

/*
 * Above and below, the gap is measured from the marker's edge to the label's
 * CENTRE: a label is one line of text, positioned by its centre, and half a
 * line's height is comfortably less than this either way.
 */
export const LABEL_GAP: number = 10;

/*
 * Sideways it is measured to the label's near EDGE instead. A name set
 * beside its marker starts right there — measuring to the centre would push
 * a twenty-character box half its own width away from the thing it names.
 */
export const LABEL_SIDE_GAP: number = 5;

// Labels this close to each other read as collided even when they do not touch.
const LABEL_PADDING: number = 2;

/*
 * The box a name occupies on screen, padding included. This is the unit the
 * whole collision pass works in: a name is reserved as one of these, and
 * everything it has to keep clear of — the other names, the marker bodies —
 * is compared as one of these too.
 */
export interface LabelBounds {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/*
 * Where a marker's name sits relative to it. Below reads best — the eye goes
 * marker-then-name — so it is tried first, then above, then the two sides,
 * then the corners.
 *
 * This is a preference order, not a ranking of quality: every one of these
 * is a perfectly readable place for a name, and having eight to choose from
 * instead of two is most of what keeps a level's names on the map at all.
 */
export type LabelDirection =
  | "below"
  | "above"
  | "right"
  | "left"
  | "below-right"
  | "below-left"
  | "above-right"
  | "above-left";

export const LABEL_DIRECTIONS: Array<LabelDirection> = [
  "below",
  "above",
  "right",
  "left",
  "below-right",
  "below-left",
  "above-right",
  "above-left",
];

// The compass as a step per axis. Diagonals are normalised where they are used.
const DIRECTION_STEPS: Record<LabelDirection, { x: number; y: number }> = {
  below: { x: 0, y: 1 },
  above: { x: 0, y: -1 },
  right: { x: 1, y: 0 },
  left: { x: -1, y: 0 },
  "below-right": { x: 1, y: 1 },
  "below-left": { x: -1, y: 1 },
  "above-right": { x: 1, y: -1 },
  "above-left": { x: -1, y: -1 },
};

/*
 * ── Names that cannot fit against their marker ─────────────────────────
 *
 * Eight positions around a marker are plenty for a map whose markers are
 * spread over a country. They are nowhere near enough for a dozen units in
 * one retail park.
 *
 * Those units arrive at near-identical coordinates. The collision layout
 * fans their MARKERS apart into a disc a few dozen screen units across (see
 * Geo/MarkerLayout.ts) so none of them is hidden — but a name is a box
 * roughly seventy screen units wide, and a dozen of those do not fit in the
 * ring around a disc that small. Every name but the first two used to be
 * dropped, and zooming in never brought them back: zoom multiplies the
 * distance between two markers in the WORLD, and between two units on the
 * same street that distance is zero.
 *
 * So a name with nowhere to sit is PUSHED off its marker, a step at a time,
 * until it finds room — and once it is off, a thin thread is drawn from the
 * marker to the name so it is still obvious whose name it is. That is the
 * same bargain the marker layout already makes with position, and it is
 * what lets a dozen names spread over the space around a pile-up instead of
 * two of them fitting and ten vanishing.
 */
export const LABEL_PUSH_STEP: number = 8;

/*
 * How far a name may be pushed from its marker, in screen units. Past it the
 * reader is tracing a line across the map rather than reading a label, and
 * dropping the name is more honest than pretending the thread explains it.
 *
 * It is dimensioned against the worst case the map can actually present:
 * MAX_LABELLED_MARKERS markers, all on one point, all named at the
 * MAX_MARKER_LABEL_CHARS cap. That seats every name with the furthest of
 * them sitting just about on this number — a dozen units in one retail park,
 * which is what this is really for, never gets past a third of it.
 *
 * Note this is longer than MAX_MARKER_DISPLACEMENT, which bounds how far a
 * MARKER may be moved. That is deliberate: a marker carries a position, and
 * moving one a long way makes the map wrong. A name carries nothing but
 * itself.
 */
export const MAX_LABEL_PUSH: number = 176;

/*
 * ── Where the push is worth its threads, and where it is not ───────────
 *
 * The push and the thread are one bargain: a name leaves its marker, and a
 * line pays for the move by saying whose name it is. That bargain is a good
 * one at the UNIT level — a dozen units in one retail park arrive at
 * near-identical coordinates, and a thread apiece is what lets all twelve
 * keep their names instead of two fitting and ten vanishing.
 *
 * It is a bad one at every level above. There the markers stand for whole
 * regions and markets, thirty-odd of them scattered over a continent, and
 * thirty threads crossing each other are not a set of pointers — they are a
 * web, and tracing one line back to its marker is harder than having no
 * label at all (issue #3372). The names on those levels are also the ones a
 * reader needs least: the marker is a shape you click to go deeper, and
 * hovering it names it.
 *
 * So above the unit level a name may not leave its marker. It takes one of
 * the eight positions AGAINST it or it is dropped, and dropping it costs
 * nothing a hover does not give back. No thread is drawn because none is
 * earned: leaderLineFor already returns null for an unpushed name, so
 * clamping the spiral to its first ring is the whole of the suppression.
 */
export interface MarkerLabelOptions {
  /*
   * Whether a name with nowhere to sit against its marker may be pushed
   * clear of it and joined back by a thread. Omitted reads as true — the
   * historical behaviour, which is what the flat dashboard widget wants,
   * since every name it draws already stands for one single site.
   */
  allowLabelThreads: boolean;
  /*
   * The frame the map opens on. A name that its edge would cut off, or that
   * reads as the name of the marker beside its own, takes another place or
   * stays off: a few letters of a name, or the wrong one, are worse than
   * none, and the marker says its name when it is pointed at. Left out, any
   * place will do: whoever moved the map can move it again.
   */
  frame?: MapViewport | undefined;
  /*
   * Whether that frame is all there is to see, as in a widget, which nobody
   * can zoom. A name whose thread would run through another marker or name
   * stays off there too: it would look like the other marker's for good.
   */
  isFrameFixed?: boolean | undefined;
}

/*
 * Ceiling on the candidate positions examined per call. Fitting on the first
 * try is the normal case — a map with room on it never gets past the first
 * candidate for any marker — and this only bites on a level so crowded that
 * most of its names are being pushed. Names are resolved again on every zoom
 * step, and a map that stutters under a wheel is a worse map than one with a
 * couple of names missing from a crowd.
 */
const MAX_LABEL_CANDIDATE_VISITS: number = 120_000;

// Where a label's text is anchored horizontally, as SVG spells it.
export type LabelTextAnchor = "middle" | "start" | "end";

/*
 * The thread from a marker to a name that no longer sits against it, in
 * SCREEN units RELATIVE to the marker's drawn position — so a renderer
 * divides by the zoom and adds the marker's coordinates, exactly as it does
 * for every other screen-sized piece of the map.
 *
 * It starts on the marker's edge rather than at its centre, so the line does
 * not print over the marker it belongs to, and ends on the nearest edge of
 * the label's box rather than at the text, so it does not print over the
 * name either.
 */
export interface LabelLeaderLine {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

/**
 * Everything a renderer needs to draw one name: nothing here has to be
 * re-derived, and nothing may be.
 *
 * The collision pass reserved a box at an exact size and offset. A renderer
 * that computed its own offset would be free to draw the name somewhere the
 * pass never checked — which is worse than having no collision pass at all,
 * because the overlap would then look deliberate.
 */
export interface LabelPlacement {
  direction: LabelDirection;
  /*
   * How far past its attached position the name had to be pushed, in screen
   * units. Zero for a name sitting against its marker, which is the case
   * for nearly every name on nearly every map.
   */
  push: number;
  /*
   * Where the text is anchored, relative to the marker's DRAWN position, in
   * screen units. Add the marker's coordinates and divide by the zoom.
   */
  offsetX: number;
  offsetY: number;
  textAnchor: LabelTextAnchor;
  // Null when the name is against its marker and needs no explaining.
  leaderLine: LabelLeaderLine | null;
}

/*
 * A container is drawn as a square of side CONTAINER_SIDE_FACTOR * r, so
 * everything that has to keep clear of it — its label, its thread, its
 * neighbours' labels — clears the SIDE rather than the circumscribed circle.
 */
const markerHalfExtent: (marker: MapMarker) => number = (
  marker: MapMarker,
): number => {
  return marker.isContainer
    ? (marker.screenRadius * CONTAINER_SIDE_FACTOR) / 2
    : marker.screenRadius;
};

// The box a name occupies, padding included, in screen units.
const labelBoxSize: (marker: MapMarker) => { width: number; height: number } = (
  marker: MapMarker,
): { width: number; height: number } => {
  return {
    width:
      Math.max(marker.label.length * LABEL_CHAR_WIDTH, LABEL_CHAR_WIDTH) +
      LABEL_PADDING * 2,
    height: LABEL_HEIGHT + LABEL_PADDING * 2,
  };
};

// One position a name could take: the box it would occupy, and how to draw it.
interface LabelCandidate {
  direction: LabelDirection;
  push: number;
  rect: LabelBounds;
  offsetX: number;
  offsetY: number;
  textAnchor: LabelTextAnchor;
}

/**
 * The box a name would occupy in one direction, pushed `push` screen units
 * further out than its attached position.
 *
 * The push is applied along the UNIT vector of the direction, so one step is
 * the same distance whichever of the eight ways it goes — a corner is not
 * quietly forty percent further out than a side.
 */
const labelCandidateAt: (
  marker: MapMarker,
  zoom: number,
  direction: LabelDirection,
  push: number,
) => LabelCandidate = (
  marker: MapMarker,
  zoom: number,
  direction: LabelDirection,
  push: number,
): LabelCandidate => {
  const step: { x: number; y: number } = DIRECTION_STEPS[direction];
  const length: number = Math.sqrt(step.x * step.x + step.y * step.y);
  const unitX: number = step.x / length;
  const unitY: number = step.y / length;

  const half: number = markerHalfExtent(marker);
  const size: { width: number; height: number } = labelBoxSize(marker);
  const markerX: number = marker.x * zoom;
  const markerY: number = marker.y * zoom;

  const centerX: number =
    markerX + step.x * (half + LABEL_SIDE_GAP + size.width / 2) + unitX * push;
  const centerY: number = markerY + step.y * (half + LABEL_GAP) + unitY * push;

  /*
   * The text itself is narrower than its box by the padding either side.
   * A name beside its marker is anchored on the edge nearest the marker, so
   * it reads outwards from the thing it names.
   */
  const textWidth: number = size.width - LABEL_PADDING * 2;
  const textAnchor: LabelTextAnchor =
    step.x === 0 ? "middle" : step.x > 0 ? "start" : "end";
  const textX: number =
    step.x === 0
      ? centerX
      : step.x > 0
        ? centerX - textWidth / 2
        : centerX + textWidth / 2;

  return {
    direction: direction,
    push: push,
    rect: {
      left: centerX - size.width / 2,
      right: centerX + size.width / 2,
      top: centerY - size.height / 2,
      bottom: centerY + size.height / 2,
    },
    offsetX: textX - markerX,
    offsetY: centerY - markerY,
    textAnchor: textAnchor,
  };
};

// The marker's own body, in the same screen units as its label rect.
const markerBodyRect: (marker: MapMarker, zoom: number) => LabelBounds = (
  marker: MapMarker,
  zoom: number,
): LabelBounds => {
  const half: number = markerHalfExtent(marker);
  const centerX: number = marker.x * zoom;
  const centerY: number = marker.y * zoom;
  return {
    left: centerX - half,
    right: centerX + half,
    top: centerY - half,
    bottom: centerY + half,
  };
};

const rectsOverlap: (a: LabelBounds, b: LabelBounds) => boolean = (
  a: LabelBounds,
  b: LabelBounds,
): boolean => {
  return !(
    a.right <= b.left ||
    a.left >= b.right ||
    a.bottom <= b.top ||
    a.top >= b.bottom
  );
};

/*
 * How much nearer to its own marker than to any other a name without a thread
 * has to stand to read as its own, in screen units.
 */
const NAME_APART: number = 2;

// How far apart two boxes are at their nearest, in screen units.
const gapBetween: (a: LabelBounds, b: LabelBounds) => number = (
  a: LabelBounds,
  b: LabelBounds,
): number => {
  return Math.hypot(
    Math.max(0, b.left - a.right, a.left - b.right),
    Math.max(0, b.top - a.bottom, a.top - b.bottom),
  );
};

/**
 * The thread from a marker to a pushed name, or null when the name is still
 * sitting against its marker and nothing needs explaining.
 *
 * Relative to the marker's drawn position, in screen units.
 */
const leaderLineFor: (
  marker: MapMarker,
  zoom: number,
  candidate: LabelCandidate,
) => LabelLeaderLine | null = (
  marker: MapMarker,
  zoom: number,
  candidate: LabelCandidate,
): LabelLeaderLine | null => {
  if (candidate.push <= 0) {
    return null;
  }

  const markerX: number = marker.x * zoom;
  const markerY: number = marker.y * zoom;
  /*
   * The point on the label's box closest to the marker — which for a name
   * directly below is the middle of its top edge, and for a name off to one
   * side is the middle of its near edge. Aiming at the box rather than at
   * the text keeps the thread from ending inside the glyphs.
   */
  const nearX: number = Math.min(
    Math.max(markerX, candidate.rect.left),
    candidate.rect.right,
  );
  const nearY: number = Math.min(
    Math.max(markerY, candidate.rect.top),
    candidate.rect.bottom,
  );

  const deltaX: number = nearX - markerX;
  const deltaY: number = nearY - markerY;
  const distance: number = Math.sqrt(deltaX * deltaX + deltaY * deltaY);
  const half: number = markerHalfExtent(marker);
  // Nothing to draw if the box reaches the marker's edge on its own.
  if (distance <= half) {
    return null;
  }

  return {
    x1: (deltaX / distance) * half,
    y1: (deltaY / distance) * half,
    x2: deltaX,
    y2: deltaY,
  };
};

/**
 * Whether a line segment passes through a box.
 *
 * Liang–Barsky, which answers this without allocating and without a special
 * case for a vertical or horizontal segment — and both are the common case
 * here, since a name pushed straight down has a perfectly vertical thread.
 * Touching an edge does not count as crossing it: a thread that ends exactly
 * on a neighbouring box's edge is not passing through it.
 */
const segmentCrossesRect: (
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  rect: LabelBounds,
) => boolean = (
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  rect: LabelBounds,
): boolean => {
  const deltaX: number = x2 - x1;
  const deltaY: number = y2 - y1;
  const edges: Array<number> = [-deltaX, deltaX, -deltaY, deltaY];
  const distances: Array<number> = [
    x1 - rect.left,
    rect.right - x1,
    y1 - rect.top,
    rect.bottom - y1,
  ];

  let enter: number = 0;
  let exit: number = 1;

  for (let index: number = 0; index < 4; index++) {
    const edge: number = edges[index]!;
    const distance: number = distances[index]!;
    if (edge === 0) {
      // Parallel to this edge: outside it means the segment misses entirely.
      if (distance < 0) {
        return false;
      }
      continue;
    }
    const crossing: number = distance / edge;
    if (edge < 0) {
      if (crossing > exit) {
        return false;
      }
      if (crossing > enter) {
        enter = crossing;
      }
    } else {
      if (crossing < enter) {
        return false;
      }
      if (crossing < exit) {
        exit = crossing;
      }
    }
  }

  return enter < exit;
};

/**
 * Where each marker draws its name at this zoom — and which markers, if any,
 * do not get to draw one at all.
 *
 * Three regions whose centroids fall in the same corner of a state print
 * their names on top of each other, which is worse than printing none of
 * them: an overlapped label is unreadable AND it hides its neighbour. So
 * names are placed greedily in paint order — biggest marker first, since
 * that is the one a reader is most likely to be looking for — and each one
 * takes the first position that is clear of every name already placed and
 * of every other marker's body. A name half-covered by the neighbouring
 * region's disc reads as a rendering bug, not as a dense map.
 *
 * "The first position" is a spiral outwards: the eight places around the
 * marker itself, then the same eight a step further out, and so on up to
 * MAX_LABEL_PUSH — see the note above LABEL_PUSH_STEP for why a name has to
 * be allowed to leave its marker at all. A name that has been pushed keeps a
 * thread back, and the search prefers a position whose thread crosses
 * nothing to one that fits but has to cross a name already on the map.
 *
 * `options.allowLabelThreads: false` stops the spiral at that first ring —
 * see MarkerLabelOptions for why the levels above the unit level ask for
 * that. Nothing else about the search changes, but the result is NOT simply
 * the same map minus the names that travelled. The pass is greedy over one
 * shared set of reserved boxes, so a name that is dropped also releases the
 * box it would have taken: a later marker can then find a position against
 * its own marker that was occupied before, and take it. Names move between
 * the eight positions, and a name that only fitted because a neighbour had
 * been pushed out of its way can be dropped in its turn.
 *
 * What holds either way is what the pass exists to guarantee: every name
 * drawn is clear of every other name and of every marker's body, no name is
 * drawn away from the marker it belongs to, and a map with room on it —
 * where nothing had to travel in the first place — is drawn identically.
 *
 * Zoom is the only thing this depends on, not the pan: markers keep their
 * relative distances as the frame moves, so a drag never re-decides where a
 * name goes. Zooming in genuinely separates markers that are apart in the
 * world, and their names walk back in towards them.
 */
export const resolveMarkerLabels: (
  markers: Array<MapMarker>,
  zoom: number,
  options?: MarkerLabelOptions | undefined,
) => Map<string, LabelPlacement> = (
  markers: Array<MapMarker>,
  zoom: number,
  options?: MarkerLabelOptions | undefined,
): Map<string, LabelPlacement> => {
  const safeZoom: number = safeMapZoom(zoom);
  /*
   * How far a name is allowed to travel from its marker — the whole of the
   * thread policy, expressed as the one number the spiral reads. Clamped to
   * the first ring, every name either sits against its marker or is dropped,
   * and leaderLineFor hands back null for all of them.
   */
  const maxPush: number =
    options && !options.allowLabelThreads ? 0 : MAX_LABEL_PUSH;
  const resolved: Map<string, LabelPlacement> = new Map<
    string,
    LabelPlacement
  >();
  const placed: Array<LabelBounds> = [];

  /*
   * A marker with coordinates that are not finite is drawn nowhere, so it has
   * no body to keep clear of and no place to hang a name. Its entry is null
   * rather than a rectangle of NaNs, because every comparison against a NaN
   * is false and rectsOverlap would therefore report it as overlapping EVERY
   * candidate — costing every other marker on the level its name.
   *
   * Geo/MarkerLayout.ts passes the same markers straight through for the
   * same reason: this is not the place that decides whether they are drawn.
   */
  const bodies: Array<LabelBounds | null> = markers.map(
    (marker: MapMarker): LabelBounds | null => {
      return Number.isFinite(marker.x) && Number.isFinite(marker.y)
        ? markerBodyRect(marker, safeZoom)
        : null;
    },
  );

  const frame: MapViewport | undefined =
    options?.frame && clampViewport(options.frame);

  let visits: number = 0;

  const fits: (rect: LabelBounds, index: number) => boolean = (
    rect: LabelBounds,
    index: number,
  ): boolean => {
    if (
      frame &&
      (rect.left < frame.x * safeZoom ||
        rect.top < frame.y * safeZoom ||
        rect.right > (frame.x + frame.width) * safeZoom ||
        rect.bottom > (frame.y + frame.height) * safeZoom)
    ) {
      return false;
    }
    for (const other of placed) {
      if (rectsOverlap(rect, other)) {
        return false;
      }
    }
    for (let other: number = 0; other < bodies.length; other++) {
      const body: LabelBounds | null = bodies[other]!;
      /*
       * Its own body never counts: the label is deliberately placed hard
       * against it, and a generous glyph-width estimate can graze it.
       */
      if (other !== index && body && rectsOverlap(rect, body)) {
        return false;
      }
    }
    return true;
  };

  // One with a thread says whose name it is, wherever it stands.
  const isPlainlyItsOwn: (rect: LabelBounds, index: number) => boolean = (
    rect: LabelBounds,
    index: number,
  ): boolean => {
    const reach: number = gapBetween(rect, bodies[index]!) + NAME_APART;
    return !bodies.some((body: LabelBounds | null, other: number): boolean => {
      return other !== index && body !== null && gapBetween(rect, body) < reach;
    });
  };

  /*
   * A thread that runs through a name, or through another marker, is worse
   * than no thread: it points at the wrong thing. On a map that can be zoomed
   * nothing is dropped over it — a crossed thread still beats a missing name —
   * but a position that avoids it wins over one that does not.
   */
  const threadIsClear: (
    marker: MapMarker,
    leader: LabelLeaderLine,
    index: number,
  ) => boolean = (
    marker: MapMarker,
    leader: LabelLeaderLine,
    index: number,
  ): boolean => {
    const fromX: number = marker.x * safeZoom + leader.x1;
    const fromY: number = marker.y * safeZoom + leader.y1;
    const toX: number = marker.x * safeZoom + leader.x2;
    const toY: number = marker.y * safeZoom + leader.y2;
    for (const other of placed) {
      if (segmentCrossesRect(fromX, fromY, toX, toY, other)) {
        return false;
      }
    }
    for (let other: number = 0; other < bodies.length; other++) {
      const body: LabelBounds | null = bodies[other]!;
      if (
        other !== index &&
        body &&
        segmentCrossesRect(fromX, fromY, toX, toY, body)
      ) {
        return false;
      }
    }
    return true;
  };

  /*
   * The spiral, walked outwards. The first position that fits AND whose
   * thread crosses nothing wins outright; the first that merely fits is
   * kept as the fallback, so a name is only ever dropped when the whole
   * spiral had nowhere to put it. On a map nobody can zoom there is no
   * fallback.
   */
  const chooseCandidate: (
    marker: MapMarker,
    index: number,
  ) => LabelCandidate | null = (
    marker: MapMarker,
    index: number,
  ): LabelCandidate | null => {
    let fallback: LabelCandidate | null = null;

    for (let push: number = 0; push <= maxPush; push += LABEL_PUSH_STEP) {
      /*
       * Out of budget: the eight positions AGAINST the marker are still
       * tried — they are eight comparisons, and they are the ones that fit
       * on an ordinary map — but the spiral stops here. Degrading to "a name
       * with room around it keeps it" beats a cliff where every remaining
       * marker on the level goes nameless at once.
       */
      if (push > 0 && visits >= MAX_LABEL_CANDIDATE_VISITS) {
        return fallback;
      }

      for (const direction of LABEL_DIRECTIONS) {
        visits++;

        const candidate: LabelCandidate = labelCandidateAt(
          marker,
          safeZoom,
          direction,
          push,
        );
        if (!fits(candidate.rect, index)) {
          continue;
        }

        const leader: LabelLeaderLine | null = leaderLineFor(
          marker,
          safeZoom,
          candidate,
        );
        if (!leader) {
          if (!frame || isPlainlyItsOwn(candidate.rect, index)) {
            return candidate;
          }
          continue;
        }
        if (threadIsClear(marker, leader, index)) {
          return candidate;
        }
        if (!fallback && !options?.isFrameFixed) {
          fallback = candidate;
        }
      }
    }

    return fallback;
  };

  for (let index: number = 0; index < markers.length; index++) {
    const marker: MapMarker = markers[index]!;
    // No name to draw, or nowhere on the map to draw it (see `bodies`).
    if (!marker.label || !bodies[index]) {
      continue;
    }

    const candidate: LabelCandidate | null = chooseCandidate(marker, index);
    if (!candidate) {
      continue;
    }

    placed.push(candidate.rect);
    resolved.set(marker.key, {
      direction: candidate.direction,
      push: candidate.push,
      offsetX: candidate.offsetX,
      offsetY: candidate.offsetY,
      textAnchor: candidate.textAnchor,
      leaderLine: leaderLineFor(marker, safeZoom, candidate),
    });
  }

  return resolved;
};

/**
 * The box resolveMarkerLabels reserved for this name, in screen units.
 *
 * The pass guarantees these do not overlap each other or any marker's body;
 * that guarantee is only worth anything while everything that cares about a
 * name's footprint asks the same function for it, rather than rebuilding the
 * geometry from the offsets and a guess at the glyph width.
 */
export const labelBounds: (
  marker: MapMarker,
  zoom: number,
  placement: LabelPlacement,
) => LabelBounds = (
  marker: MapMarker,
  zoom: number,
  placement: LabelPlacement,
): LabelBounds => {
  return labelCandidateAt(
    marker,
    safeMapZoom(zoom),
    placement.direction,
    placement.push,
  ).rect;
};

// One drawable marker. Positions are viewBox units; radius is screen units.
export interface MapMarker {
  // Stable across re-renders for the same geometry — React's key.
  key: string;
  x: number;
  y: number;
  // The sites this marker stands for. Exactly one in grouped mode.
  ids: Array<string>;
  /*
   * Those sites, worst first, for the card and the list of a marker that
   * stands for places. None for a level of the hierarchy, whose tooltip says
   * how the units in it are.
   */
  sites: ReadonlyArray<MarkedSite>;
  /*
   * The figure drawn inside the marker. 1 renders as a plain pin with no
   * number — there is nothing to count.
   */
  count: number;
  screenRadius: number;
  // What it is colored by (SITE_HEALTH_COLORS).
  health: SiteHealth;
  // Draw as a container (a level you can open) rather than as a place.
  isContainer: boolean;
  // Position inferred from descendants — the marker says so.
  isApproximate: boolean;
  /** Name drawn under the marker, or "" when this marker gets no label. */
  label: string;
  tooltip: string;
}

/**
 * Accessible text for a marker in "all" mode: which site it is, where it
 * belongs and how it is, or how the sites near each other are together.
 */
const describeClusterMarker: (sites: ReadonlyArray<MarkedSite>) => string = (
  sites: ReadonlyArray<MarkedSite>,
): string => {
  const [site]: ReadonlyArray<MarkedSite> = sites;
  if (site && sites.length === 1) {
    return [
      site.detail ? `${site.name} — ${site.detail}` : site.name,
      site.status,
      ...(site.contents ? describeSiteContents(site.contents) : []),
    ].join(" · ");
  }
  return describeSiteCluster(sites).join(" · ");
};

const markedSiteOf: (site: MapSiteView) => MarkedSite = (
  site: MapSiteView,
): MarkedSite => {
  const health: SiteHealth = siteHealthOf(site);
  return {
    id: site.id,
    name: site.name,
    health: health,
    status: describeSiteHealth(health),
    detail: site.parentBreadcrumb,
    contents: site,
  };
};

export interface BuildMarkersInput {
  sites: Array<MapSiteView>;
  mode: SiteMapMode;
  // Grid cell size for "all" mode clustering, in viewBox units.
  cellSize: number;
}

/**
 * Turn map rows into drawable markers.
 *
 * GROUPED never clusters. A marker is one child of the level in view, and
 * merging two of them because they happen to sit close together would
 * recreate the exact defect this mode exists to fix: a number on the map
 * that stands for nothing the customer has a name for. They can overlap;
 * zoom separates them, and the smaller marker is painted last so it stays
 * reachable under the bigger one.
 *
 * ALL clusters by screen proximity, which is the right thing when every
 * marker really is one store.
 *
 * Output order is paint order, and it is deterministic: markers are sorted
 * by descending count with the id as the tie-break, so the same data always
 * draws the same way.
 */
export const buildMapMarkers: (input: BuildMarkersInput) => Array<MapMarker> = (
  input: BuildMarkersInput,
): Array<MapMarker> => {
  const { pins }: BuildPinsResult = buildPins(
    input.sites.map((site: MapSiteView): PinnableSite => {
      return {
        id: site.id,
        latitude: site.latitude,
        longitude: site.longitude,
        statusPriority: site.statusPriority,
        count: input.mode === "grouped" ? markerCountForSite(site) : 1,
      };
    }),
  );

  const siteById: Map<string, MapSiteView> = new Map<string, MapSiteView>();
  for (const site of input.sites) {
    siteById.set(site.id, site);
  }

  if (input.mode === "all") {
    return clusterPoints(pins, input.cellSize).map(
      (cluster: GeoCluster): MapMarker => {
        const members: Array<MarkedSite> = cluster.ids
          .map((id: string): MapSiteView | undefined => {
            return siteById.get(id);
          })
          .filter((site: MapSiteView | undefined): site is MapSiteView => {
            return site !== undefined;
          })
          .map(markedSiteOf)
          .sort(compareSiteHealth);
        return {
          /*
           * Its lowest member, never where it is: a mean differs in its last
           * bits with the order of the rows, and a marker drawn anew on a
           * poll would take the list opened from it along.
           */
          key: cluster.ids[0] as string,
          x: cluster.x,
          y: cluster.y,
          ids: cluster.ids,
          sites: members,
          count: cluster.totalCount,
          screenRadius: clusterRadius(cluster.totalCount),
          health: healthOfSites(countHealthOfSites(members)),
          isContainer: false,
          isApproximate: false,
          label: "",
          tooltip: describeClusterMarker(members),
        };
      },
    );
  }

  const counts: Array<number> = pins.map((pin: GeoClusterPoint): number => {
    return pin.count ?? 1;
  });
  const maxCount: number = counts.length > 0 ? Math.max(...counts) : 1;
  const showLabels: boolean = pins.length <= MAX_LABELLED_MARKERS;

  const markers: Array<MapMarker> = [];
  for (const pin of pins) {
    const site: MapSiteView | undefined = siteById.get(pin.id);
    if (!site) {
      continue;
    }
    const count: number = pin.count ?? 1;
    markers.push({
      key: site.id,
      x: pin.x,
      y: pin.y,
      ids: [site.id],
      sites: [],
      count: count,
      screenRadius: groupedMarkerRadius(count, maxCount),
      health: markerHealthForSite(site),
      isContainer: site.isContainer,
      isApproximate: site.isDerivedLocation,
      label: showLabels ? truncateMarkerLabel(site.name) : "",
      tooltip: describeMarkerSite(site),
    });
  }

  /*
   * Biggest first, so the smallest marker is painted last and a single
   * store never disappears under the region that contains its neighbours.
   */
  markers.sort((a: MapMarker, b: MapMarker): number => {
    if (a.count !== b.count) {
      return b.count - a.count;
    }
    return a.key < b.key ? -1 : a.key > b.key ? 1 : 0;
  });

  return markers;
};

/*
 * ── Where a marker is DRAWN ────────────────────────────────────────────
 *
 * Paint order stopped being enough the moment two markers landed on the same
 * point. The smaller one being painted last only helps while there is some
 * of the bigger one left to see: a market whose centroid is its parent's, or
 * six regions whose derived positions all average out over the same city,
 * draw N markers in one place and show ONE. The rest cannot be hovered,
 * named or clicked, and nothing on screen admits they exist.
 *
 * So markers are laid out before they are drawn: anything that would cover
 * another is pushed off it by the smallest amount that clears the overlap,
 * and keeps a line back to where it really is. See Geo/MarkerLayout.ts.
 */

// A marker plus where the map actually draws it.
export interface PlacedMapMarker extends MapMarker {
  // Where the marker belongs — the far end of its leader line.
  anchorX: number;
  anchorY: number;
  /*
   * Pushed clear of the spot it belongs to, rather than merely nudged within
   * its own footprint. The map draws a leader line for exactly these, and
   * says so in the legend.
   */
  needsLeaderLine: boolean;
}

/**
 * The radius that has to stay clear around a marker, in screen units: its
 * own radius, or — for a container — the radius of the circle that contains
 * the square it is drawn as.
 */
export const collisionRadiusOfMarker: (marker: MapMarker) => number = (
  marker: MapMarker,
): number => {
  const radius: number =
    Number.isFinite(marker.screenRadius) && marker.screenRadius > 0
      ? marker.screenRadius
      : 0;
  return marker.isContainer ? radius * CONTAINER_COLLISION_FACTOR : radius;
};

/**
 * Place markers so that none of them covers another at this zoom.
 *
 * Returns the markers in PAINT order — the order they came in — each
 * carrying the position it is drawn at, the position it belongs to, and
 * whether the two differ enough to be worth a leader line. Markers with room
 * around them come back untouched, so a map with nothing overlapping on it
 * draws every marker exactly where the customer's coordinates put it.
 */
export const layoutMapMarkers: (
  markers: Array<MapMarker>,
  zoom: number,
) => Array<PlacedMapMarker> = (
  markers: Array<MapMarker>,
  zoom: number,
): Array<PlacedMapMarker> => {
  const placements: Array<MarkerPlacement> = resolveMarkerCollisions(
    markers.map((marker: MapMarker): CollidableMarker => {
      return {
        key: marker.key,
        x: marker.x,
        y: marker.y,
        radius: collisionRadiusOfMarker(marker),
      };
    }),
    zoom,
  );

  return markers.map((marker: MapMarker, index: number): PlacedMapMarker => {
    const placement: MarkerPlacement | undefined = placements[index];
    if (!placement) {
      return {
        ...marker,
        anchorX: marker.x,
        anchorY: marker.y,
        needsLeaderLine: false,
      };
    }
    return {
      ...marker,
      x: placement.x,
      y: placement.y,
      anchorX: placement.anchorX,
      anchorY: placement.anchorY,
      needsLeaderLine: placement.needsLeaderLine,
    };
  });
};

// How far the soft halo of a marker reaches past its edge, in screen units.
export const MARKER_HALO: number = 4;

/*
 * How often a frame is widened for its markers before it is taken as it is.
 * In a wider frame the markers stand closer together and push each other
 * further, so one round may not do; two or three nearly always settle it.
 */
const MAX_FIT_ROUNDS: number = 6;

/**
 * The frame a map opens on: around where its sites are, and wide enough for
 * their markers as they are drawn. A marker keeps its size on screen and is
 * pushed off its neighbors, so the edge of a phone's map or of a small widget
 * could otherwise cut the outermost one in half, and in a widget nobody can
 * pan to the rest of it.
 */
export const fitViewportToMarkers: (input: {
  points: Array<ViewportPoint>;
  box?: MapBox | null | undefined;
  // The markers as they are drawn at a scale (mapScale).
  markersAt: (scale: number) => Array<MapMarker>;
}) => MapViewport = (input: {
  points: Array<ViewportPoint>;
  box?: MapBox | null | undefined;
  markersAt: (scale: number) => Array<MapMarker>;
}): MapViewport => {
  let viewport: MapViewport = fitViewportToPoints(input.points, input.box);

  for (let round: number = 0; round < MAX_FIT_ROUNDS; round++) {
    const scale: number = mapScale(viewport, input.box);
    let left: number = viewport.x;
    let top: number = viewport.y;
    let right: number = viewport.x + viewport.width;
    let bottom: number = viewport.y + viewport.height;

    for (const marker of input.markersAt(scale)) {
      if (!Number.isFinite(marker.x) || !Number.isFinite(marker.y)) {
        continue;
      }
      const reach: number =
        (collisionRadiusOfMarker(marker) + MARKER_HALO) / scale;
      left = Math.min(left, marker.x - reach);
      top = Math.min(top, marker.y - reach);
      right = Math.max(right, marker.x + reach);
      bottom = Math.max(bottom, marker.y + reach);
    }

    // Grown on the sides that cut a marker, in the shape of the box.
    const width: number = Math.max(
      right - left,
      ((bottom - top) * viewport.width) / viewport.height,
    );
    if (width <= viewport.width) {
      break;
    }
    const height: number = (width * viewport.height) / viewport.width;
    viewport = clampViewport({
      x: (left + right - width) / 2,
      y: (top + bottom - height) / 2,
      width: width,
      height: height,
    });
  }

  return viewport;
};

/*
 * ── Link lines ─────────────────────────────────────────────────────────
 *
 * A map of where the sites are is only half of a network. The other half is
 * what is CONNECTED to what — the WAN links, the fibre pairs — and until
 * now those existed on this page only as a strip of chips under the map and
 * as edges on the child graph, never on the map itself.
 *
 * Two rules matter here, and both come straight from what a link IS:
 *
 *   A link is drawn whether or not a monitor is attached to it. The monitor
 *   decides the line's COLOR, never whether the line exists — a fibre pair
 *   nobody has pointed a monitor at is still part of the network, and a map
 *   that hid it would be describing a different network from the one the
 *   customer modelled.
 *
 *   A line is drawn between MARKERS, at the positions the markers are
 *   actually drawn at (see layoutMapMarkers). A line to where a marker
 *   would have been if it had not been nudged clear of its neighbour points
 *   at nothing.
 */

/*
 * The neutral a link with no monitor on it is drawn in — slate-400, the
 * same neutral the child graph uses for its unmonitored edges, so the two
 * views of the same link agree.
 */
export const DEFAULT_MAP_LINK_COLOR: string = "#94a3b8";

/*
 * How far apart two links between the SAME pair of markers bow, in screen
 * units. Drawn straight, the second of them would sit exactly on top of the
 * first: one line on screen where the customer has modelled two, with the
 * one on top silently deciding what color the pair looks like.
 */
export const MAP_LINK_PARALLEL_OFFSET: number = 16;

/**
 * How far the nth link between one pair of markers bows away from the
 * straight line between them, in screen units.
 *
 * The first is straight — the overwhelmingly common case is one link
 * between two sites, and bowing it would be decoration. The rest alternate
 * sides in widening steps so a bundle stays symmetric about the line it
 * belongs to instead of drifting off to one side.
 */
export const parallelLinkOffset: (index: number) => number = (
  index: number,
): number => {
  const safeIndex: number =
    Number.isFinite(index) && index > 0 ? Math.floor(index) : 0;
  if (safeIndex === 0) {
    return 0;
  }
  const step: number = Math.ceil(safeIndex / 2);
  const side: number = safeIndex % 2 === 1 ? 1 : -1;
  return side * step * MAP_LINK_PARALLEL_OFFSET;
};

/**
 * The color a link's line is drawn in: the color of the monitor status
 * attached to it, or the neutral when there is no monitor (or when the
 * status carries no color of its own).
 */
export const mapLinkColor: (link: {
  monitorStatus?: { color: string | undefined } | undefined;
}) => string = (link: {
  monitorStatus?: { color: string | undefined } | undefined;
}): string => {
  return (
    (link.monitorStatus && link.monitorStatus.color) || DEFAULT_MAP_LINK_COLOR
  );
};

/**
 * Hover/accessible text for one line: what the link is called, and what the
 * monitor on it currently says. "No monitor attached" is the honest answer
 * for an unmonitored link — the line is grey because nothing is watching
 * it, not because something is wrong.
 */
export const describeMapLink: (link: {
  name: string;
  monitorStatus?: { name: string } | undefined;
}) => string = (link: {
  name: string;
  monitorStatus?: { name: string } | undefined;
}): string => {
  const name: string = link.name || translateTemplate("Unnamed link");
  return link.monitorStatus
    ? `${name} — ${link.monitorStatus.name}`
    : translateTemplate("{{name}} — No monitor attached", { name: name });
};

// What buildMapLinks needs off a marker: its identity, its sites, its spot.
export interface LinkableMarker {
  key: string;
  ids: Array<string>;
  x: number;
  y: number;
}

// One drawable line. All coordinates are viewBox units.
export interface DrawableMapLink {
  // Stable across re-renders — React's key. Link ids are unique.
  key: string;
  id: string;
  name: string;
  /*
   * The markers this line joins, by key rather than by site: a clustered
   * marker in "all" mode speaks for every site in it, so the site ids on the
   * link row do not identify the things actually on screen.
   *
   * Carried on the line so the map can answer "what is this marker wired
   * to" without walking the link list once per marker — see
   * SiteMapInk.buildMapAdjacency, which is what lights a marker's own links
   * when a reader points at it.
   */
  fromMarkerKey: string;
  toMarkerKey: string;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  /*
   * Quadratic control point. Equal to the midpoint for a straight line, so
   * a single link between two markers draws as a plain segment.
   */
  controlX: number;
  controlY: number;
  // Where the drawn curve passes at its middle — the hover anchor.
  midX: number;
  midY: number;
  color: string;
  /*
   * A monitor is attached, so the color means something. Lines without one
   * are drawn dashed: the difference between "no monitor is watching this"
   * and "a monitor is watching this and it is fine" must survive a customer
   * whose operational status happens to be a grey.
   */
  hasMonitor: boolean;
  tooltip: string;
}

export interface BuildMapLinksInput {
  links: Array<MapLinkView>;
  // The markers as DRAWN (see layoutMapMarkers), in paint order.
  markers: Array<LinkableMarker>;
  // Current map zoom — bows stay a constant size on screen.
  zoom: number;
}

/**
 * Turn link rows into drawable lines between the markers on the map.
 *
 * A link is dropped only when the map cannot draw it:
 *
 *   - an end that has no marker (the site is not on this level, or it has
 *     no coordinates anywhere beneath it), or
 *   - both ends on the SAME marker. That is not a line, it is a dot — and
 *     in "all" mode it happens honestly, when two linked sites are close
 *     enough to share one clustered marker.
 *
 * A missing monitor is never a reason to drop one.
 *
 * Output order is input order, and parallel links between one pair of
 * markers are bowed apart in the order they arrive, so the same payload
 * always draws the same picture.
 */
export const buildMapLinks: (
  input: BuildMapLinksInput,
) => Array<DrawableMapLink> = (
  input: BuildMapLinksInput,
): Array<DrawableMapLink> => {
  const safeZoom: number =
    Number.isFinite(input.zoom) && input.zoom > 0 ? input.zoom : 1;

  /*
   * Every site id to the marker that stands for it. In grouped mode that is
   * one id per marker; in "all" mode a clustered marker speaks for all of
   * the sites in it, which is what lets a link between two clustered sites
   * still be drawn between the clusters.
   */
  const markerBySiteId: Map<string, LinkableMarker> = new Map<
    string,
    LinkableMarker
  >();
  for (const marker of input.markers) {
    for (const siteId of marker.ids) {
      if (!markerBySiteId.has(siteId)) {
        markerBySiteId.set(siteId, marker);
      }
    }
  }

  const drawnPerPair: Map<string, number> = new Map<string, number>();
  const lines: Array<DrawableMapLink> = [];

  for (const link of input.links) {
    const from: LinkableMarker | undefined = markerBySiteId.get(
      link.fromSiteId,
    );
    const to: LinkableMarker | undefined = markerBySiteId.get(link.toSiteId);
    if (!from || !to || from.key === to.key) {
      continue;
    }

    // Order-independent: A→B and B→A belong to the same bundle.
    const pairKey: string =
      from.key < to.key ? `${from.key}|${to.key}` : `${to.key}|${from.key}`;
    const indexInPair: number = drawnPerPair.get(pairKey) || 0;
    drawnPerPair.set(pairKey, indexInPair + 1);

    const deltaX: number = to.x - from.x;
    const deltaY: number = to.y - from.y;
    const length: number = Math.sqrt(deltaX * deltaX + deltaY * deltaY);
    /*
     * The unit normal the bow is measured along. Two markers on the exact
     * same point have no direction to be perpendicular to; bowing straight
     * up at least keeps a bundle of links between them apart.
     */
    const normalX: number = length > 0 ? -deltaY / length : 0;
    const normalY: number = length > 0 ? deltaX / length : -1;

    const bow: number = parallelLinkOffset(indexInPair) / safeZoom;
    const midX: number = (from.x + to.x) / 2 + normalX * bow;
    const midY: number = (from.y + to.y) / 2 + normalY * bow;

    lines.push({
      key: link.id,
      id: link.id,
      name: link.name,
      fromMarkerKey: from.key,
      toMarkerKey: to.key,
      x1: from.x,
      y1: from.y,
      x2: to.x,
      y2: to.y,
      /*
       * A quadratic curve passes through its control point at half the
       * offset, so the control goes twice as far out as the bow the drawn
       * line is meant to have.
       */
      controlX: (from.x + to.x) / 2 + normalX * bow * 2,
      controlY: (from.y + to.y) / 2 + normalY * bow * 2,
      midX: midX,
      midY: midY,
      color: mapLinkColor(link),
      hasMonitor: Boolean(link.monitorStatus),
      tooltip: describeMapLink(link),
    });
  }

  return lines;
};

/**
 * The SVG path for one line: a quadratic through its control point, which
 * is the straight segment when the link is not bowed.
 */
export const mapLinkPath: (link: DrawableMapLink) => string = (
  link: DrawableMapLink,
): string => {
  return `M ${link.x1} ${link.y1} Q ${link.controlX} ${link.controlY} ${link.x2} ${link.y2}`;
};
