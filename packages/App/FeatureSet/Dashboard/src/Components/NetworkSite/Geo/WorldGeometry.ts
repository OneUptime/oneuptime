/*
 * On-demand loader for the checked-in outlines of the world — countries,
 * states and lakes — shared by every surface that draws the map: the Network
 * Map page's SiteGeoMap and the Network Map dashboard widget.
 *
 * Kept react-free (and out of either component) so both share ONE cache: the
 * widget and the page drawn on the same screen fetch the outlines once
 * between them, and so the loader can be unit-tested in a plain
 * Node/TypeScript environment — see GeoProjection.ts for why that matters.
 */

/*
 * One drawable outline, already projected into the Robinson viewBox: a
 * country's coastline in the two country tiers, one country's whole set of
 * internal state and province lines in the subdivision tier, or all of the
 * lakes in the two lake tiers.
 */
export interface GeometryFeature {
  id: string;
  name: string;
  path: string;
}

export interface GeometryFile {
  viewBox: string;
  features: Array<GeometryFeature>;
}

/*
 * Geometry ships in five files (see Scripts/Geo/README.md), all in the same
 * viewBox, so swapping or stacking them never moves an outline or a pin:
 *
 *   overview      — small country outlines, drawn at continent-and-wider zoom.
 *   overviewLakes — the largest lakes, to go with them.
 *   detail        — ~6x larger country outlines, fetched only once somebody
 *                   zooms in far enough for the overview's generalization to
 *                   read as chunky.
 *   detailLakes   — the lakes that show up beside those.
 *   subdivisions  — the state, province and territory lines INSIDE those
 *                   outlines, drawn on top of the detail tier once the map is
 *                   zoomed in past SUBDIVISION_GEOMETRY_MIN_ZOOM. A country
 *                   outline on its own gives a pin in the middle of the United
 *                   States or India nothing to be located against.
 *
 * None of them is statically imported. Every route module in the dashboard
 * lands in one shared esbuild chunk, so a static import here would make every
 * page — Incidents, a monitor, Settings — download and parse outlines it
 * never draws. They are loaded on demand and memoized for the life of the
 * tab.
 *
 * They stay .json rather than .svg on purpose: esbuild base64-inlines an
 * imported .svg, which would put us straight back in the shared chunk.
 */
export type GeometryTier =
  | "overview"
  | "overviewLakes"
  | "detail"
  | "detailLakes"
  | "subdivisions";

/*
 * The import() calls are written out rather than built from a variable so
 * esbuild can statically see every target and emit a chunk for each.
 */
const importGeometryFile: (tier: GeometryTier) => Promise<unknown> = (
  tier: GeometryTier,
): Promise<unknown> => {
  switch (tier) {
    case "overview":
      return import("./WorldCountriesGeometry.json");
    case "overviewLakes":
      return import("./WorldLakesGeometry.json");
    case "detail":
      return import("./WorldCountriesDetailGeometry.json");
    case "detailLakes":
      return import("./WorldLakesDetailGeometry.json");
    case "subdivisions":
      return import("./WorldSubdivisionsGeometry.json");
  }
};

const geometryCache: Partial<Record<GeometryTier, Array<GeometryFeature>>> = {};

/** Outlines already in memory for this tier, or null if none are yet. */
export const getCachedGeometryFeatures: (
  tier: GeometryTier,
) => Array<GeometryFeature> | null = (
  tier: GeometryTier,
): Array<GeometryFeature> | null => {
  return geometryCache[tier] || null;
};

export const loadGeometryFeatures: (
  tier: GeometryTier,
) => Promise<Array<GeometryFeature>> = async (
  tier: GeometryTier,
): Promise<Array<GeometryFeature>> => {
  const cached: Array<GeometryFeature> | undefined = geometryCache[tier];
  if (cached) {
    return cached;
  }

  const loaded: unknown = await importGeometryFile(tier);

  // JSON modules arrive under `default` once bundled, bare under ts-jest.
  const file: GeometryFile = ((loaded as { default?: GeometryFile }).default ||
    loaded) as GeometryFile;
  const features: Array<GeometryFeature> = file.features || [];
  geometryCache[tier] = features;
  return features;
};
