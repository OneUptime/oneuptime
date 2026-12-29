import { describe, expect, test } from "@jest/globals";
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
  fitNetworkMapViewport,
  NETWORK_MAP_MAX_SITES_CEILING,
  networkMapPoints,
  resolveNetworkMapMaxSites,
  toNetworkMapSites,
} from "../../FeatureSet/Dashboard/src/Components/Dashboard/Components/NetworkMapWidgetData";
import {
  SITE_HEALTH_LEGEND,
  SiteHealth,
  SiteHealthLegendEntry,
} from "../../FeatureSet/Dashboard/src/Components/NetworkSite/SiteHealth";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import {
  MapBox,
  MapViewport,
  WORLD_VIEWPORT,
  mapScale,
  zoomOfViewport,
} from "../../FeatureSet/Dashboard/src/Components/NetworkSite/Geo/GeoViewport";
import {
  ROBINSON_VIEW_BOX_HEIGHT,
  ROBINSON_VIEW_BOX_WIDTH,
  projectRobinson,
} from "../../FeatureSet/Dashboard/src/Components/NetworkSite/Geo/GeoProjection";
import {
  LabelBounds,
  MAX_LABELLED_MARKERS,
  labelBounds,
} from "../../FeatureSet/Dashboard/src/Components/NetworkSite/SiteMapViewModel";

/*
 * The react-free half of the Network Map dashboard widget: narrowing
 * NetworkSite rows into pins, clustering them, coloring them, and the words
 * printed under the map.
 *
 * The cases that matter most are the dishonest ones — a site with no
 * coordinates silently vanishing, an outage hidden inside a green cluster,
 * or a footer claiming the map holds a network it has only part of. Every
 * one of those is a map that looks complete and is not.
 */

// -- Fixtures --------------------------------------------------------------

type MakeInput = (
  overrides?: Partial<NetworkMapSiteInput>,
) => NetworkMapSiteInput;

const input: MakeInput = (
  overrides: Partial<NetworkMapSiteInput> = {},
): NetworkMapSiteInput => {
  return {
    id: "site-1",
    name: "London HQ",
    siteType: "Region",
    latitude: 51.5,
    longitude: -0.12,
    statusName: "Operational",
    statusColor: "#10b981",
    statusPriority: 1,
    isOperational: true,
    isOffline: false,
    ...overrides,
  };
};

type MakeSite = (overrides?: Partial<NetworkMapSite>) => NetworkMapSite;

const site: MakeSite = (
  overrides: Partial<NetworkMapSite> = {},
): NetworkMapSite => {
  return {
    id: "site-1",
    name: "London HQ",
    siteType: "Region",
    latitude: 51.5,
    longitude: -0.12,
    statusName: "Operational",
    statusColor: null,
    statusPriority: 1,
    health: "operational",
    ...overrides,
  };
};

function narrow(rows: Array<NetworkMapSiteInput>): NetworkMapSitesResult {
  return toNetworkMapSites(rows);
}

// The markers of the whole world, one screen unit to a unit of it.
function markers(
  sites: Array<NetworkMapSite>,
  showLabels: boolean = true,
  scale: number = 1,
): Array<NetworkMapMarker> {
  return buildNetworkMapMarkers({
    sites: sites,
    viewport: WORLD_VIEWPORT,
    scale: scale,
    showLabels: showLabels,
  });
}

// The markers as a widget of this size draws them: fitted to its sites.
function widgetMarkers(
  sites: Array<NetworkMapSite>,
  box: MapBox,
): Array<NetworkMapMarker> {
  const viewport: MapViewport = fitNetworkMapViewport(sites, box);
  return buildNetworkMapMarkers({
    sites: sites,
    viewport: viewport,
    scale: mapScale(viewport, box),
    showLabels: true,
  });
}

// -- toNetworkMapSites -----------------------------------------------------

describe("toNetworkMapSites", () => {
  test("narrows a well-formed row faithfully", () => {
    const result: NetworkMapSitesResult = narrow([input()]);

    expect(result.unplacedCount).toBe(0);
    expect(result.sites).toEqual([
      {
        id: "site-1",
        name: "London HQ",
        siteType: "Region",
        latitude: 51.5,
        longitude: -0.12,
        statusName: "Operational",
        statusColor: "#10b981",
        statusPriority: 1,
        health: "operational",
      },
    ]);
  });

  test("returns an empty result for no rows at all", () => {
    expect(narrow([])).toEqual({ sites: [], unplacedCount: 0 });
  });

  /*
   * A row with no id could not be keyed, deduped or linked, so it is dropped
   * outright rather than counted as unplaced — it is not a site the reader
   * is missing from the map, it is not a site.
   */
  test("drops rows with no id without counting them as unplaced", () => {
    const result: NetworkMapSitesResult = narrow([
      input({ id: "" }),
      input({ id: null }),
      input({ id: undefined }),
    ]);

    expect(result.sites).toHaveLength(0);
    expect(result.unplacedCount).toBe(0);
  });

  /*
   * The opposite case: a real site that simply has no coordinates yet. It
   * must be COUNTED, because a site missing from the map while its card sits
   * right underneath is a bug report waiting to happen.
   */
  test("counts a site with no coordinates as unplaced rather than dropping it silently", () => {
    const result: NetworkMapSitesResult = narrow([
      input({ id: "a", latitude: undefined, longitude: undefined }),
      input({ id: "b", latitude: null, longitude: null }),
      input({ id: "c", latitude: 10, longitude: undefined }),
      input({ id: "d", longitude: 10, latitude: undefined }),
    ]);

    expect(result.sites).toHaveLength(0);
    expect(result.unplacedCount).toBe(4);
  });

  /*
   * A CSV import that shifts a column by one puts a longitude in the
   * latitude field. 1246.7 would project to a marker — and a frame fitted
   * around it — somewhere no site is.
   */
  test("rejects coordinates outside the real latitude and longitude ranges", () => {
    const result: NetworkMapSitesResult = narrow([
      input({ id: "a", latitude: 91 }),
      input({ id: "b", latitude: -91 }),
      input({ id: "c", longitude: 181 }),
      input({ id: "d", longitude: -181 }),
      input({ id: "e", latitude: 1246.7 }),
    ]);

    expect(result.sites).toHaveLength(0);
    expect(result.unplacedCount).toBe(5);
  });

  test("accepts the exact poles and the antimeridian", () => {
    const result: NetworkMapSitesResult = narrow([
      input({ id: "a", latitude: 90, longitude: 180 }),
      input({ id: "b", latitude: -90, longitude: -180 }),
      input({ id: "c", latitude: 0, longitude: 0 }),
    ]);

    expect(result.sites).toHaveLength(3);
    expect(result.unplacedCount).toBe(0);
  });

  test("rejects non-finite and non-numeric coordinates", () => {
    const result: NetworkMapSitesResult = narrow([
      input({ id: "a", latitude: Number.NaN }),
      input({ id: "b", longitude: Number.POSITIVE_INFINITY }),
      input({ id: "c", latitude: "51.5" as unknown as number }),
    ]);

    expect(result.sites).toHaveLength(0);
    expect(result.unplacedCount).toBe(3);
  });

  test("falls back to readable placeholders for a missing name and status", () => {
    const result: NetworkMapSitesResult = narrow([
      input({ name: undefined, statusName: undefined }),
    ]);

    expect(result.sites[0]?.name).toBe("Unnamed site");
    expect(result.sites[0]?.statusName).toBe("No status yet");
  });

  test("trims whitespace and treats a blank string as absent", () => {
    const result: NetworkMapSitesResult = narrow([
      input({ name: "  Paris  ", siteType: "   ", statusColor: "  " }),
    ]);

    expect(result.sites[0]?.name).toBe("Paris");
    expect(result.sites[0]?.siteType).toBe("");
    expect(result.sites[0]?.statusColor).toBeNull();
  });

  /*
   * A site that has never been rolled up has no verdict at all, and
   * collapsing that to "offline" would paint a brand new estate entirely
   * red. An offline status and a degraded one are not the same either.
   */
  test("tells offline, degraded and no status apart", () => {
    const result: NetworkMapSitesResult = narrow([
      input({ id: "a", isOperational: true, isOffline: false }),
      input({ id: "b", isOperational: false, isOffline: true }),
      input({ id: "c", isOperational: false, isOffline: false }),
      input({ id: "d", isOperational: undefined, isOffline: undefined }),
      input({ id: "e", isOperational: null, isOffline: null }),
      input({ id: "f", isOperational: "true" as unknown as boolean }),
      // From a server that does not say which status is offline.
      input({ id: "g", isOperational: false, isOffline: undefined }),
    ]);

    expect(
      result.sites.map((s: NetworkMapSite): SiteHealth => {
        return s.health;
      }),
    ).toEqual([
      "operational",
      "offline",
      "degraded",
      "none",
      "none",
      "none",
      "offline",
    ]);
  });

  test("defaults a missing or non-finite status priority to zero", () => {
    const result: NetworkMapSitesResult = narrow([
      input({ id: "a", statusPriority: undefined }),
      input({ id: "b", statusPriority: Number.NaN }),
      input({ id: "c", statusPriority: 7 }),
    ]);

    expect(
      result.sites.map((s: NetworkMapSite): number => {
        return s.statusPriority;
      }),
    ).toEqual([0, 0, 7]);
  });

  test("preserves input order for the rows it keeps", () => {
    const result: NetworkMapSitesResult = narrow([
      input({ id: "c" }),
      input({ id: "a" }),
      input({ id: "b" }),
    ]);

    expect(
      result.sites.map((s: NetworkMapSite): string => {
        return s.id;
      }),
    ).toEqual(["c", "a", "b"]);
  });

  test("never throws on a completely malformed row", () => {
    expect(() => {
      return toNetworkMapSites([
        {} as NetworkMapSiteInput,
        null as unknown as NetworkMapSiteInput,
        undefined as unknown as NetworkMapSiteInput,
      ]);
    }).not.toThrow();
  });
});

// -- buildNetworkMapMarkers ------------------------------------------------

describe("buildNetworkMapMarkers", () => {
  test("draws nothing for no sites", () => {
    expect(markers([])).toEqual([]);
  });

  test("projects a lone site to its Robinson position", () => {
    const only: NetworkMapMarker = markers([site()])[0] as NetworkMapMarker;
    const [x, y]: [number, number] = projectRobinson(51.5, -0.12);

    expect(only.x).toBeCloseTo(x, 6);
    expect(only.y).toBeCloseTo(y, 6);
    expect(only.ids).toEqual(["site-1"]);
    expect(only.count).toBe(1);
  });

  test("merges sites that share a grid cell into one marker", () => {
    const result: Array<NetworkMapMarker> = markers([
      site({ id: "a", latitude: 51.5, longitude: -0.12 }),
      site({ id: "b", latitude: 51.51, longitude: -0.13 }),
    ]);

    expect(result).toHaveLength(1);
    expect(result[0]?.count).toBe(2);
    expect(result[0]?.ids).toEqual(["a", "b"]);
  });

  test("keeps distant sites as separate markers", () => {
    const result: Array<NetworkMapMarker> = markers([
      site({ id: "london", latitude: 51.5, longitude: -0.12 }),
      site({ id: "sydney", latitude: -33.87, longitude: 151.21 }),
    ]);

    expect(result).toHaveLength(2);
  });

  /*
   * What shares a marker is a distance on the screen: a widget framed to one
   * country tells apart the towns that a world map puts on one marker.
   */
  test("sites near each other come apart as the frame closes in on them", () => {
    // Paris and Brussels.
    const nearby: Array<NetworkMapSite> = [
      site({ id: "a", latitude: 48.85, longitude: 2.35 }),
      site({ id: "b", latitude: 50.85, longitude: 4.35 }),
    ];

    expect(markers(nearby)).toHaveLength(1);
    expect(markers(nearby, true, 20)).toHaveLength(2);
    expect(widgetMarkers(nearby, { width: 400, height: 260 })).toHaveLength(2);
  });

  /*
   * The rule itself is pinned in SiteHealth.test.ts, with the full map's:
   * these hold the widget to it. An outage must never hide inside a calm
   * cluster, and a site nothing has polled yet must never look like one
   * (#22003).
   */
  test("colors a cluster by the worst of the sites that have a status", () => {
    const clusterOf: (healths: Array<SiteHealth>) => NetworkMapMarker = (
      healths: Array<SiteHealth>,
    ): NetworkMapMarker => {
      const result: Array<NetworkMapMarker> = markers(
        healths.map((health: SiteHealth, index: number): NetworkMapSite => {
          return site({
            id: `site-${index}`,
            latitude: 51.5 + index * 0.01,
            health: health,
          });
        }),
      );
      expect(result).toHaveLength(1);
      return result[0]!;
    };

    expect(clusterOf(["operational", "operational"]).health).toBe(
      "operational",
    );
    expect(clusterOf(["operational", "none", "none"]).health).toBe(
      "operational",
    );
    expect(clusterOf(["operational", "degraded", "none"]).health).toBe(
      "degraded",
    );
    expect(clusterOf(["operational", "degraded", "offline"]).health).toBe(
      "offline",
    );
    expect(clusterOf(["none", "none"]).health).toBe("none");
  });

  /*
   * The legend under the map is only true if every marker obeys it. A
   * project can color its statuses anything, so painting one site's own hex
   * would make the same status one color alone, another inside a cluster,
   * and a third on the Network Map page. A marker carries its health and
   * nothing else to be colored by.
   */
  test("a marker is only ever a health the legend names", () => {
    const named: Array<SiteHealth> = SITE_HEALTH_LEGEND.map(
      (entry: SiteHealthLegendEntry): SiteHealth => {
        return entry.health;
      },
    );
    const result: Array<NetworkMapMarker> = markers([
      site({ id: "a", statusColor: "#7c3aed" }),
      site({
        id: "b",
        statusColor: "#123456",
        health: "offline",
        latitude: 40,
      }),
      site({ id: "c", statusColor: "#abcdef", health: "none", latitude: 20 }),
    ]);

    expect(result).toHaveLength(3);
    for (const marker of result) {
      expect(named).toContain(marker.health);
      expect(Object.values(marker)).not.toContain("#7c3aed");
    }
  });

  test("labels a single-site marker with its site name, placed below it", () => {
    const only: NetworkMapMarker = markers([
      site({ name: "Camden Store" }),
    ])[0] as NetworkMapMarker;

    expect(only.label).toBe("Camden Store");
    // Below reads best — the eye goes marker, then name.
    expect(only.labelPlacement?.direction).toBe("below");
    // Nothing to move out of the way of, so nothing is moved.
    expect(only.labelPlacement?.push).toBe(0);
    expect(only.labelPlacement?.leaderLine).toBeNull();
  });

  /*
   * Nine sites a short drive apart: far enough on this map to be a marker
   * each, and far too close for nine names to sit side by side under them.
   * One that does not fit against its marker is pushed off it and threaded
   * back, as far as its thread runs clear. Nobody can zoom a widget in to see
   * whose a thread through another marker is: such a name stays off, and the
   * marker says it when it is pointed at (#22004).
   */
  const CROWDED_SCALE: number = 14;
  function crowdedCity(): Array<NetworkMapSite> {
    return Array.from(
      { length: 9 },
      (_unused: unknown, index: number): NetworkMapSite => {
        return site({
          id: `site-${index}`,
          name: `A Fairly Long Name ${index}`,
          latitude: 51.5 + Math.floor(index / 3) * 0.7,
          longitude: -0.12 + (index % 3) * 0.8,
        });
      },
    );
  }

  test("pushes a name that does not fit where its thread runs clear, and leaves it off elsewhere", () => {
    const result: Array<NetworkMapMarker> = markers(
      crowdedCity(),
      true,
      CROWDED_SCALE,
    );

    expect(result.length).toBe(9);
    expect(
      result.filter((marker: NetworkMapMarker): boolean => {
        return marker.labelPlacement === null;
      }),
    ).toHaveLength(1);
    // Named on the map or not, each still has the name its card says.
    expect(
      result.map((marker: NetworkMapMarker): string | undefined => {
        return marker.sites[0]?.name;
      }),
    ).toEqual(
      crowdedCity().map((crowded: NetworkMapSite): string => {
        return crowded.name;
      }),
    );

    // Some of these cannot possibly have fitted where they wanted to.
    const pushed: Array<NetworkMapMarker> = result.filter(
      (marker: NetworkMapMarker): boolean => {
        return (marker.labelPlacement?.push ?? 0) > 0;
      },
    );
    expect(pushed.length).toBeGreaterThan(0);
    // And exactly those carry the thread that explains where they belong.
    for (const marker of result) {
      expect(Boolean(marker.labelPlacement?.leaderLine)).toBe(
        pushed.includes(marker),
      );
    }
  });

  /*
   * Zoom genuinely separates markers that are apart in the world, so the
   * names walk back in against them, the threads go away and none stays off.
   * This is what keeps a busy frame from being a permanent scattering of
   * labels.
   */
  test("names settle back against their markers as the frame zooms in", () => {
    const crowded: Array<NetworkMapSite> = crowdedCity();

    const countPushed: (scale: number) => number = (scale: number): number => {
      return markers(crowded, true, scale).filter(
        (marker: NetworkMapMarker): boolean => {
          return (marker.labelPlacement?.push ?? 0) > 0;
        },
      ).length;
    };

    expect(countPushed(CROWDED_SCALE)).toBeGreaterThan(0);
    expect(countPushed(CROWDED_SCALE * 5)).toBe(0);
    expect(
      nameBounds(markers(crowded, true, CROWDED_SCALE * 5), CROWDED_SCALE * 5),
    ).toHaveLength(9);
  });

  // The room each name the widget draws takes, in screen units.
  function nameBounds(
    drawn: Array<NetworkMapMarker>,
    scale: number,
  ): Array<LabelBounds> {
    return drawn.flatMap((marker: NetworkMapMarker): Array<LabelBounds> => {
      return marker.labelPlacement
        ? [labelBounds(marker, scale, marker.labelPlacement)]
        : [];
    });
  }

  /*
   * A name is never printed on top of another one, however crowded the
   * frame: an overlapped label is unreadable AND it hides its neighbour.
   */
  test("no two names the widget draws overlap", () => {
    const boxes: Array<LabelBounds> = nameBounds(
      markers(crowdedCity(), true, CROWDED_SCALE),
      CROWDED_SCALE,
    );

    expect(boxes.length).toBe(8);
    for (let a: number = 0; a < boxes.length; a++) {
      for (let b: number = a + 1; b < boxes.length; b++) {
        const first: LabelBounds = boxes[a]!;
        const second: LabelBounds = boxes[b]!;
        expect(
          first.right <= second.left ||
            first.left >= second.right ||
            first.bottom <= second.top ||
            first.top >= second.bottom,
        ).toBe(true);
      }
    }
  });

  /*
   * Nobody can pan a widget: a name its edge cuts off could never be read.
   * A row of stores from one side of the frame to the other is the case that
   * used to run out of it (#22004).
   */
  test.each([
    ["as it is added", { width: 640, height: 300 }],
    ["small and square", { width: 240, height: 240 }],
    ["wide and low", { width: 900, height: 160 }],
  ])("no name leaves a widget %s", (_name: string, box: MapBox): void => {
    const stores: Array<NetworkMapSite> = [
      site({ id: "a", name: "Fulfilment North", longitude: -5 }),
      site({ id: "b", name: "Fulfilment South", latitude: 45, longitude: 2 }),
      site({ id: "c", name: "Fulfilment East", latitude: 48, longitude: 16 }),
      site({ id: "d", name: "Fulfilment West", latitude: 41, longitude: -8 }),
    ];
    const viewport: MapViewport = fitNetworkMapViewport(stores, box);
    const scale: number = mapScale(viewport, box);
    const bounds: Array<LabelBounds> = nameBounds(
      widgetMarkers(stores, box),
      scale,
    );

    expect(bounds.length).toBeGreaterThan(0);
    for (const name of bounds) {
      expect(name.left).toBeGreaterThanOrEqual(viewport.x * scale - 1e-6);
      expect(name.top).toBeGreaterThanOrEqual(viewport.y * scale - 1e-6);
      expect(name.right).toBeLessThanOrEqual(
        (viewport.x + viewport.width) * scale + 1e-6,
      );
      expect(name.bottom).toBeLessThanOrEqual(
        (viewport.y + viewport.height) * scale + 1e-6,
      );
    }
  });

  /*
   * Two markers can fall into neighboring cells and still cover each other,
   * and nobody can zoom the widget in to get at the one below.
   */
  test("markers that would cover each other are moved apart, each with its real spot", () => {
    // Twelve sites in a town, and one just over the edge of their cell.
    const town: Array<NetworkMapSite> = Array.from(
      { length: 12 },
      (_unused: unknown, index: number): NetworkMapSite => {
        return site({ id: `town-${index}`, latitude: 0, longitude: -1.9 });
      },
    );
    const result: Array<NetworkMapMarker> = markers([
      ...town,
      site({ id: "outside", latitude: 0, longitude: -1.1 }),
    ]);
    const [cluster, lone]: Array<NetworkMapMarker> = result;

    expect(result).toHaveLength(2);
    expect(cluster!.count).toBe(12);
    expect(
      Math.hypot(cluster!.x - lone!.x, cluster!.y - lone!.y),
    ).toBeGreaterThanOrEqual(cluster!.screenRadius + lone!.screenRadius);
    // The thread leads back to where the site is.
    expect(lone!.needsLeaderLine).toBe(true);
    const [x, y]: [number, number] = projectRobinson(0, -1.1);
    expect(lone!.anchorX).toBeCloseTo(x, 6);
    expect(lone!.anchorY).toBeCloseTo(y, 6);
  });

  test("gives a cluster no label, since it stands for more than one name", () => {
    const result: Array<NetworkMapMarker> = markers([
      site({ id: "a" }),
      site({ id: "b", latitude: 51.51 }),
    ]);

    expect(result[0]?.label).toBe("");
    expect(result[0]?.labelPlacement).toBeNull();
  });

  test("drops labels entirely when the widget asks for none", () => {
    const only: NetworkMapMarker = markers(
      [site()],
      false,
    )[0] as NetworkMapMarker;

    expect(only.label).toBe("");
    expect(only.labelPlacement).toBeNull();
  });

  test("truncates a long site name rather than letting it span the map", () => {
    const label: string = markers([
      site({ name: "A Very Long Franchise Unit Name That Runs On" }),
    ])[0]?.label as string;

    expect(label.length).toBeLessThan(
      "A Very Long Franchise Unit Name That Runs On".length,
    );
    expect(label.endsWith("…")).toBe(true);
  });

  /*
   * Past a certain density, names overlap into an unreadable mat — which is
   * worse than no names, because an overlapped label also hides its
   * neighbour. The tooltip still carries every one.
   */
  test("takes every label off once the map is too busy for them", () => {
    /*
     * A 7x7 lattice spread across the whole world — far enough apart that
     * every site is its own marker, so the 49 markers genuinely cross the
     * MAX_LABELLED_MARKERS threshold rather than clustering back under it.
     */
    const busy: Array<NetworkMapSite> = Array.from(
      { length: 49 },
      (_unused: unknown, index: number): NetworkMapSite => {
        return site({
          id: `site-${index}`,
          name: `Site ${index}`,
          latitude: -60 + Math.floor(index / 7) * 20,
          longitude: -170 + (index % 7) * 50,
        });
      },
    );

    const result: Array<NetworkMapMarker> = markers(busy);

    expect(result.length).toBeGreaterThan(MAX_LABELLED_MARKERS);
    expect(
      result.every((marker: NetworkMapMarker): boolean => {
        return marker.label === "";
      }),
    ).toBe(true);
  });

  test("names a single site, its type and its status in the tooltip", () => {
    expect(
      markers([site({ name: "Camden", siteType: "Store" })])[0]?.tooltip,
    ).toBe("Camden · Store · Operational");
  });

  test("omits the type from the tooltip when the site has none", () => {
    expect(markers([site({ name: "Camden", siteType: "" })])[0]?.tooltip).toBe(
      "Camden · Operational",
    );
  });

  test("lists cluster members in the tooltip and counts the overflow", () => {
    const many: Array<NetworkMapSite> = Array.from(
      { length: 8 },
      (_unused: unknown, index: number): NetworkMapSite => {
        return site({
          id: `site-${index}`,
          name: `Site ${index}`,
          latitude: 51.5 + index * 0.001,
        });
      },
    );

    const tooltip: string = markers(many)[0]?.tooltip as string;

    expect(tooltip).toBe(
      "8 sites · Operational · Site 0, Site 1, Site 2, Site 3, Site 4, +3 more",
    );
  });

  test("says how many members have no status, and names the worst first", () => {
    const [cluster]: Array<NetworkMapMarker> = markers([
      site({ id: "a", name: "Leeds", latitude: 51.5 }),
      site({ id: "b", name: "York", latitude: 51.501, health: "none" }),
      site({ id: "c", name: "Hull", latitude: 51.502, health: "degraded" }),
    ]);

    expect(cluster?.tooltip).toBe(
      "3 sites · 1 degraded · 1 operational · 1 with no status yet · Hull, Leeds, York",
    );
  });

  /*
   * What the marker's card and its list show: the status as the project
   * named it, in the reader's words where it is a default one.
   */
  test("a marker carries its sites, worst first, each with its own status", () => {
    const [cluster]: Array<NetworkMapMarker> = markers([
      site({ id: "a", name: "Leeds", latitude: 51.5 }),
      site({
        id: "b",
        name: "Hull",
        latitude: 51.501,
        health: "degraded",
        statusName: "Impaired WAN",
        siteType: "",
      }),
      site({
        id: "c",
        name: "York",
        latitude: 51.502,
        health: "offline",
        statusName: "Offline",
        siteType: "Store",
      }),
    ]);

    expect(cluster?.sites).toEqual([
      {
        id: "c",
        name: "York",
        health: "offline",
        status: "Offline",
        detail: "Store",
      },
      {
        id: "b",
        name: "Hull",
        health: "degraded",
        status: "Impaired WAN",
        detail: "",
      },
      {
        id: "a",
        name: "Leeds",
        health: "operational",
        status: "Operational",
        detail: "Region",
      },
    ]);
    // The order of the list is not the order the cluster is keyed by.
    expect(cluster?.key).toBe("a");
  });

  /*
   * Output order is PAINT order. The smallest marker has to be painted last
   * or a single store disappears under the cluster holding its neighbours.
   */
  test("returns markers biggest-first so small ones are painted on top", () => {
    const result: Array<NetworkMapMarker> = markers([
      site({ id: "lone", latitude: -33.87, longitude: 151.21 }),
      site({ id: "a", latitude: 51.5, longitude: -0.12 }),
      site({ id: "b", latitude: 51.51, longitude: -0.13 }),
      site({ id: "c", latitude: 51.52, longitude: -0.14 }),
    ]);

    expect(
      result.map((marker: NetworkMapMarker): number => {
        return marker.count;
      }),
    ).toEqual([3, 1]);
  });

  /*
   * The widget refetches on a timer and row order really does vary between
   * responses. Five members in one cell is the case that used to break:
   * clusterPoints averages positions by accumulating in input order, and
   * IEEE-754 addition is not associative, so the cluster centre — and any
   * key derived from it — differed in the last bits.
   */
  test("is deterministic: the same sites in any order draw the same markers", () => {
    const sites: Array<NetworkMapSite> = [
      site({ id: "a", latitude: 51.5, longitude: -0.12 }),
      site({ id: "b", latitude: 51.53, longitude: -0.17 }),
      site({ id: "c", latitude: 51.57, longitude: -0.29 }),
      site({ id: "d", latitude: 51.61, longitude: -0.33 }),
      site({ id: "e", latitude: 51.67, longitude: -0.41 }),
      site({ id: "f", latitude: -33.87, longitude: 151.21 }),
    ];

    expect(markers([...sites].reverse())).toEqual(markers(sites));
  });

  /*
   * React keys must survive a poll that returns the same sites in a
   * different order, or every marker remounts and any hover or focus on one
   * is lost.
   */
  test("keys a marker by its sites, not by its floating-point centre", () => {
    const sites: Array<NetworkMapSite> = [
      site({ id: "a", latitude: 51.5, longitude: -0.12 }),
      site({ id: "b", latitude: 51.53, longitude: -0.17 }),
      site({ id: "c", latitude: 51.57, longitude: -0.29 }),
    ];

    const forward: Array<string> = markers(sites).map(
      (marker: NetworkMapMarker): string => {
        return marker.key;
      },
    );
    const reversed: Array<string> = markers([...sites].reverse()).map(
      (marker: NetworkMapMarker): string => {
        return marker.key;
      },
    );

    expect(reversed).toEqual(forward);
    expect(forward[0]).toBe("a");
  });

  /*
   * The label budget must count markers that CAN carry a name, not all of
   * them: an estate of paired sites plus a few lone ones would otherwise
   * clear the threshold on marker count and draw no names at all.
   */
  test("spends the label budget on the markers that can actually be labelled", () => {
    const sites: Array<NetworkMapSite> = [];

    // 50 well-separated PAIRS — none of which can ever carry a label.
    for (let index: number = 0; index < 50; index++) {
      const latitude: number = -60 + Math.floor(index / 10) * 25;
      const longitude: number = -170 + (index % 10) * 36;
      sites.push(site({ id: `pair-${index}-a`, latitude, longitude }));
      sites.push(site({ id: `pair-${index}-b`, latitude, longitude }));
    }

    // Three lone sites, far from everything, that should keep their names.
    sites.push(
      site({ id: "lone-1", name: "Alpha", latitude: 10, longitude: 5 }),
    );
    sites.push(
      site({ id: "lone-2", name: "Bravo", latitude: 5, longitude: 100 }),
    );
    sites.push(
      site({ id: "lone-3", name: "Charlie", latitude: -20, longitude: -60 }),
    );

    const labelled: Array<string> = markers(sites)
      .filter((marker: NetworkMapMarker): boolean => {
        return marker.label !== "";
      })
      .map((marker: NetworkMapMarker): string => {
        return marker.label;
      });

    expect(labelled.sort()).toEqual(["Alpha", "Bravo", "Charlie"]);
  });

  test("gives every marker a stable, unique key", () => {
    const keys: Array<string> = markers([
      site({ id: "a", latitude: 51.5, longitude: -0.12 }),
      site({ id: "b", latitude: -33.87, longitude: 151.21 }),
      site({ id: "c", latitude: 40.71, longitude: -74.0 }),
    ]).map((marker: NetworkMapMarker): string => {
      return marker.key;
    });

    expect(new Set(keys).size).toBe(keys.length);
  });

  test("sizes a cluster larger than a single site, up to a cap", () => {
    const single: number = markers([site()])[0]?.screenRadius as number;
    const clustered: number = markers([
      site({ id: "a" }),
      site({ id: "b", latitude: 51.501 }),
      site({ id: "c", latitude: 51.502 }),
      site({ id: "d", latitude: 51.503 }),
    ])[0]?.screenRadius as number;

    expect(clustered).toBeGreaterThan(single);
    expect(clustered).toBeLessThanOrEqual(22);
  });
});

// -- describeNetworkMapHealth, describeNetworkMap ----------------------------

describe("the words over the map", () => {
  const estate: (healths: Array<SiteHealth>) => Array<NetworkMapSite> = (
    healths: Array<SiteHealth>,
  ): Array<NetworkMapSite> => {
    return healths.map((health: SiteHealth, index: number): NetworkMapSite => {
      return site({ id: `site-${index}`, health: health });
    });
  };

  test("a healthy network is only counted", () => {
    expect(describeNetworkMapHealth([])).toBe("0 sites");
    expect(describeNetworkMapHealth(estate(["operational"]))).toBe("1 site");
    // Two that nothing has polled yet are no trouble.
    expect(
      describeNetworkMapHealth(estate(["operational", "none", "none"])),
    ).toBe("3 sites");
  });

  test("what is wrong comes first, offline and degraded apart", () => {
    expect(
      describeNetworkMapHealth(
        estate(["operational", "degraded", "offline", "degraded", "none"]),
      ),
    ).toBe("1 offline · 2 degraded");
    expect(describeNetworkMapHealth(estate(["offline", "offline"]))).toBe(
      "2 offline",
    );
  });

  test("a screen reader is told how all of the sites are", () => {
    expect(describeNetworkMap(estate(["operational", "offline", "none"]))).toBe(
      "World map of 3 network sites: 1 offline · 1 operational · 1 with no status yet",
    );
    expect(describeNetworkMap(estate(["operational"]))).toBe(
      "World map of 1 network site: Operational",
    );
  });
});

// -- describeNetworkMapCoverage --------------------------------------------

describe("describeNetworkMapCoverage", () => {
  test("says how many sites are mapped when the frame holds them all", () => {
    expect(
      describeNetworkMapCoverage({
        siteCount: 12,
        inViewCount: 12,
        unplacedCount: 0,
        isTruncated: false,
      }),
    ).toBe("12 sites mapped");
  });

  test("uses the singular for a network of one", () => {
    expect(
      describeNetworkMapCoverage({
        siteCount: 1,
        inViewCount: 1,
        unplacedCount: 0,
        isTruncated: false,
      }),
    ).toBe("1 site mapped");
  });

  /*
   * A count that quietly shrinks as the frame tightens reads as sites
   * disappearing. Once the frame stops holding everything, the line has to
   * say what it does hold.
   */
  test("says what the frame holds once it stops holding everything", () => {
    expect(
      describeNetworkMapCoverage({
        siteCount: 40,
        inViewCount: 12,
        unplacedCount: 0,
        isTruncated: false,
      }),
    ).toBe("12 of 40 sites in view");
  });

  test("reports sites that have no coordinates at all", () => {
    expect(
      describeNetworkMapCoverage({
        siteCount: 10,
        inViewCount: 10,
        unplacedCount: 3,
        isTruncated: false,
      }),
    ).toBe("10 sites mapped · 3 without coordinates");
  });

  /*
   * Silence about the row cap would make a truncated map look complete —
   * the exact failure the whole coverage line exists to prevent.
   */
  test("admits when the fetch hit its cap", () => {
    expect(
      describeNetworkMapCoverage({
        siteCount: 250,
        inViewCount: 250,
        unplacedCount: 0,
        isTruncated: true,
      }),
    ).toBe("250 sites mapped · more sites not shown");
  });

  test("reports every caveat at once", () => {
    expect(
      describeNetworkMapCoverage({
        siteCount: 250,
        inViewCount: 90,
        unplacedCount: 4,
        isTruncated: true,
      }),
    ).toBe(
      "90 of 250 sites in view · 4 without coordinates · more sites not shown",
    );
  });

  test("still says something when the map drew nothing", () => {
    expect(
      describeNetworkMapCoverage({
        siteCount: 0,
        inViewCount: 0,
        unplacedCount: 0,
        isTruncated: false,
      }),
    ).toBe("0 sites mapped");
  });
});

// -- viewport --------------------------------------------------------------

describe("fitNetworkMapViewport", () => {
  test("opens on the whole world when there is nothing to frame", () => {
    expect(fitNetworkMapViewport([])).toEqual(WORLD_VIEWPORT);
  });

  test("frames a single-country estate tighter than the world", () => {
    const viewport: MapViewport = fitNetworkMapViewport([
      site({ id: "a", latitude: 51.5, longitude: -0.12 }),
      site({ id: "b", latitude: 53.48, longitude: -2.24 }),
    ]);

    expect(zoomOfViewport(viewport)).toBeGreaterThan(1);
  });

  /*
   * Equatorial longitudes on purpose: Robinson compresses the parallels
   * towards the poles, so two sites at 60° north and south of ±170° span
   * noticeably less of the projected width than the same longitudes do at
   * the equator, and would fit tighter than the world.
   */
  test("stays on the world for an estate that spans it", () => {
    const viewport: MapViewport = fitNetworkMapViewport([
      site({ id: "a", latitude: 0, longitude: -175 }),
      site({ id: "b", latitude: 0, longitude: 175 }),
    ]);

    expect(zoomOfViewport(viewport)).toBeCloseTo(1, 5);
  });

  test("keeps the frame inside the world in every direction", () => {
    const viewport: MapViewport = fitNetworkMapViewport([
      site({ id: "a", latitude: 89, longitude: 179 }),
    ]);

    expect(viewport.x).toBeGreaterThanOrEqual(0);
    expect(viewport.y).toBeGreaterThanOrEqual(0);
    expect(viewport.x + viewport.width).toBeLessThanOrEqual(
      ROBINSON_VIEW_BOX_WIDTH + 1e-6,
    );
    expect(viewport.y + viewport.height).toBeLessThanOrEqual(
      ROBINSON_VIEW_BOX_HEIGHT + 1e-6,
    );
  });

  test("takes the shape of the widget, so no part of it is empty", () => {
    const sites: Array<NetworkMapSite> = [
      site({ id: "a", latitude: 51.5, longitude: -0.12 }),
      site({ id: "b", latitude: 53.48, longitude: -2.24 }),
    ];
    for (const box of [
      { width: 640, height: 300 },
      { width: 240, height: 420 },
    ]) {
      const viewport: MapViewport = fitNetworkMapViewport(sites, box);
      expect(viewport.width / viewport.height).toBeCloseTo(
        box.width / box.height,
        6,
      );
      expect(countNetworkMapSitesInViewport(sites, viewport)).toBe(2);
    }
  });

  /*
   * Nobody can pan a widget to the rest of a marker. The stores of two cities
   * at the edges of the frame, and a third that pushes one of them outwards.
   */
  test.each([
    { width: 220, height: 160 },
    { width: 300, height: 200 },
    { width: 200, height: 420 },
    { width: 640, height: 300 },
  ])(
    "shows every marker whole in a widget of $width by $height",
    (box: MapBox) => {
      const cities: Array<[string, number, number, number]> = [
        ["Seattle", 47.6, -122.3, 9],
        ["Boise", 43.6, -116.2, 14],
        ["Denver", 39.7, -105, 3],
        ["Rotterdam", 51.9, 4.5, 11],
      ];
      const sites: Array<NetworkMapSite> = cities.flatMap(
        ([city, latitude, longitude, stores]: [
          string,
          number,
          number,
          number,
        ]): Array<NetworkMapSite> => {
          return Array.from(
            { length: stores },
            (_unused: unknown, index: number): NetworkMapSite => {
              return site({
                id: `${city}-${index}`,
                latitude: latitude + index * 0.01,
                longitude: longitude,
              });
            },
          );
        },
      );
      const viewport: MapViewport = fitNetworkMapViewport(sites, box);
      const scale: number = mapScale(viewport, box);

      const cut: Array<string> = widgetMarkers(sites, box)
        .filter((marker: NetworkMapMarker): boolean => {
          const radius: number = marker.screenRadius / scale;
          return (
            marker.x - radius < viewport.x ||
            marker.x + radius > viewport.x + viewport.width ||
            marker.y - radius < viewport.y ||
            marker.y + radius > viewport.y + viewport.height
          );
        })
        .map((marker: NetworkMapMarker): string => {
          return marker.key;
        });

      expect(cut).toEqual([]);
    },
  );

  test("frames every site it was given", () => {
    const sites: Array<NetworkMapSite> = [
      site({ id: "a", latitude: 51.5, longitude: -0.12 }),
      site({ id: "b", latitude: 48.85, longitude: 2.35 }),
      site({ id: "c", latitude: 52.52, longitude: 13.4 }),
    ];

    expect(
      countNetworkMapSitesInViewport(sites, fitNetworkMapViewport(sites)),
    ).toBe(3);
  });
});

describe("networkMapPoints", () => {
  test("projects each site once, in order", () => {
    const points: Array<{ x: number; y: number }> = networkMapPoints([
      site({ id: "a", latitude: 51.5, longitude: -0.12 }),
      site({ id: "b", latitude: -33.87, longitude: 151.21 }),
    ]);
    const [ax, ay]: [number, number] = projectRobinson(51.5, -0.12);

    expect(points).toHaveLength(2);
    expect(points[0]?.x).toBeCloseTo(ax, 6);
    expect(points[0]?.y).toBeCloseTo(ay, 6);
  });
});

describe("countNetworkMapSitesInViewport", () => {
  test("counts every site when the frame is the whole world", () => {
    expect(
      countNetworkMapSitesInViewport(
        [
          site({ id: "a", latitude: 51.5, longitude: -0.12 }),
          site({ id: "b", latitude: -33.87, longitude: 151.21 }),
        ],
        WORLD_VIEWPORT,
      ),
    ).toBe(2);
  });

  test("counts only the sites a tight frame is holding", () => {
    const london: NetworkMapSite = site({
      id: "london",
      latitude: 51.5,
      longitude: -0.12,
    });
    const sydney: NetworkMapSite = site({
      id: "sydney",
      latitude: -33.87,
      longitude: 151.21,
    });

    expect(
      countNetworkMapSitesInViewport(
        [london, sydney],
        fitNetworkMapViewport([london]),
      ),
    ).toBe(1);
  });
});

describe("resolveNetworkMapMaxSites", () => {
  const FALLBACK: number = 250;

  test("takes a plain number through", () => {
    expect(resolveNetworkMapMaxSites(40, FALLBACK)).toBe(40);
  });

  /*
   * THE case this function exists for. The settings form renders Max Sites
   * as an <input type="number"> whose onChange hands back e.target.value —
   * a STRING — and the arguments form stores it verbatim. A widget that
   * type-tested for a number would ignore the value the user just typed and
   * silently keep fetching the default, which is the one failure a settings
   * field must never have.
   */
  test("accepts the string the settings form actually stores", () => {
    expect(resolveNetworkMapMaxSites("40", FALLBACK)).toBe(40);
    expect(resolveNetworkMapMaxSites("  40  ", FALLBACK)).toBe(40);
  });

  test("falls back for anything that is not a usable count", () => {
    for (const value of [
      undefined,
      null,
      "",
      "   ",
      "not a number",
      Number.NaN,
      Number.POSITIVE_INFINITY,
      0,
      "0",
      -5,
      {},
      [],
    ]) {
      expect(resolveNetworkMapMaxSites(value, FALLBACK)).toBe(FALLBACK);
    }
  });

  test("floors a fractional count rather than sending it to the server", () => {
    expect(resolveNetworkMapMaxSites(40.9, FALLBACK)).toBe(40);
    expect(resolveNetworkMapMaxSites("40.9", FALLBACK)).toBe(40);
  });

  /*
   * A pasted 100000 would otherwise become a server-side "limit too large"
   * error and an empty widget — a settings value that breaks the widget
   * rather than being ignored.
   */
  test("clamps an absurd count to something the server will serve", () => {
    expect(resolveNetworkMapMaxSites(100000, FALLBACK)).toBe(
      NETWORK_MAP_MAX_SITES_CEILING,
    );
    expect(NETWORK_MAP_MAX_SITES_CEILING).toBeLessThan(LIMIT_PER_PROJECT);
  });

  /*
   * The widget asks for one row MORE than the cap so it can tell "exactly
   * at the cap" from "there is more", so the ceiling has to leave room for
   * that extra row inside the server's own limit.
   */
  test("leaves room for the extra probe row inside the server's limit", () => {
    expect(NETWORK_MAP_MAX_SITES_CEILING + 1).toBeLessThanOrEqual(
      LIMIT_PER_PROJECT,
    );
  });
});
