import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  GeometryFeature,
  GeometryTier,
  getCachedGeometryFeatures,
  loadGeometryFeatures,
} from "../../FeatureSet/Dashboard/src/Components/NetworkSite/Geo/WorldGeometry";
import { ROBINSON_VIEW_BOX } from "../../FeatureSet/Dashboard/src/Components/NetworkSite/Geo/GeoProjection";

/*
 * The on-demand loader for the checked-in map geometry, shared by the
 * Network Map PAGE (SiteGeoMap) and the Network Map dashboard WIDGET.
 *
 * Two invariants live here, and both are about bytes a viewer downloads:
 *
 *  - The geometry is ~800 KB across the five tiers, and every route module
 *    in the dashboard lands in ONE shared esbuild chunk. A static import
 *    would make Incidents, a monitor and Settings all download and parse
 *    country outlines they never draw.
 *
 *  - The cache is module-level, so a page showing the full map above a
 *    dashboard tile fetches the outlines once between them rather than
 *    once each. That only holds while both surfaces go through THIS module
 *    — which they do through one hook, Geo/useMapGeometry.
 */

const GEO_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Components",
  "NetworkSite",
  "Geo",
);

function readSource(fileName: string): string {
  return fs.readFileSync(path.join(GEO_DIR, fileName), "utf8");
}

const WIDGET_PATH: string = path.join(
  GEO_DIR,
  "..",
  "..",
  "Dashboard",
  "Components",
  "NetworkMapWidgetPicture.tsx",
);

const SITE_GEO_MAP_PATH: string = path.join(GEO_DIR, "..", "SiteGeoMap.tsx");

const GEOMETRY_FILES: Record<GeometryTier, string> = {
  overview: "WorldCountriesGeometry.json",
  overviewLakes: "WorldLakesGeometry.json",
  detail: "WorldCountriesDetailGeometry.json",
  detailLakes: "WorldLakesDetailGeometry.json",
  subdivisions: "WorldSubdivisionsGeometry.json",
};

const HANDS_ITS_FRAME_OVER: RegExp = /useMapGeometry\((props\.)?viewport\)/;

const GEOMETRY_TIERS: Array<GeometryTier> = Object.keys(
  GEOMETRY_FILES,
) as Array<GeometryTier>;

describe("WorldGeometry source", () => {
  test("no tier is statically imported", () => {
    expect(readSource("WorldGeometry.ts")).not.toMatch(
      /import \S+ from "\.\/World\w*\.json";/,
    );
  });

  test("every tier is loaded lazily, by literal specifier", () => {
    // Literal specifiers so esbuild can see every target and split them out.
    const source: string = readSource("WorldGeometry.ts");

    for (const tier of GEOMETRY_TIERS) {
      expect(source).toContain(
        `case "${tier}":\n      return import("./${GEOMETRY_FILES[tier]}");`,
      );
    }
  });

  /*
   * Both consumers must go through this module, or the shared cache is a
   * lie and the second surface on screen re-downloads 600 KB. The hook they
   * share is also the one place that decides which tiers a frame calls for:
   * the detailed ones only once it is close enough for them to show, on the
   * page as on a dashboard, so a widget that shows a whole continent never
   * downloads them (GeoViewport.test.ts holds the frames themselves).
   */
  test("both map surfaces load their outlines through this module", () => {
    const hook: string = readSource("useMapGeometry.ts");

    expect(hook).toContain('from "./WorldGeometry"');
    expect(hook).toContain("loadGeometryFeatures(tier)");
    expect(hook).toContain("shouldUseDetailGeometry(viewport)");
    expect(hook).toContain("shouldUseSubdivisionGeometry(viewport)");

    for (const consumer of [SITE_GEO_MAP_PATH, WIDGET_PATH]) {
      const source: string = fs.readFileSync(consumer, "utf8");

      expect(source).toContain("Geo/useMapGeometry");
      expect(source).toMatch(HANDS_ITS_FRAME_OVER);
      // Nobody re-implements the import() or keeps a second cache.
      expect(source).not.toContain("loadGeometryFeatures");
      for (const tier of GEOMETRY_TIERS) {
        expect(source).not.toContain(GEOMETRY_FILES[tier]);
      }
    }
  });
});

describe("loadGeometryFeatures", () => {
  test("loads the overview tier as drawable outlines", async () => {
    const features: Array<GeometryFeature> =
      await loadGeometryFeatures("overview");

    expect(features.length).toBeGreaterThan(0);

    for (const feature of features) {
      expect(typeof feature.id).toBe("string");
      expect(feature.id.length).toBeGreaterThan(0);
      expect(typeof feature.name).toBe("string");
      expect(typeof feature.path).toBe("string");
      expect(feature.path.length).toBeGreaterThan(0);
    }
  });

  test("returns the SAME array on a second call, so nothing is re-parsed", async () => {
    const first: Array<GeometryFeature> =
      await loadGeometryFeatures("overview");
    const second: Array<GeometryFeature> =
      await loadGeometryFeatures("overview");

    expect(second).toBe(first);
  });

  test("exposes the cached tier synchronously once it has been loaded", async () => {
    const loaded: Array<GeometryFeature> =
      await loadGeometryFeatures("overview");

    expect(getCachedGeometryFeatures("overview")).toBe(loaded);
  });

  test("keeps every tier in its own cache slot", async () => {
    const loaded: Array<Array<GeometryFeature>> = [];

    for (const tier of GEOMETRY_TIERS) {
      loaded.push(await loadGeometryFeatures(tier));
    }

    expect(new Set(loaded).size).toBe(GEOMETRY_TIERS.length);
    GEOMETRY_TIERS.forEach((tier: GeometryTier, index: number) => {
      expect(getCachedGeometryFeatures(tier)).toBe(loaded[index]);
    });
  });

  /*
   * The subdivision tier is drawn ON TOP of the detail outlines rather than
   * instead of them, so a mismatch here would not swap one map for another —
   * it would put every state line somewhere its own country is not.
   */
  test.each([
    ["state and province lines", "subdivisions"],
    ["largest lakes", "overviewLakes"],
    ["detailed lakes", "detailLakes"],
  ] as Array<[string, GeometryTier]>)(
    "loads the %s as drawable paths",
    async (_name: string, tier: GeometryTier) => {
      const features: Array<GeometryFeature> = await loadGeometryFeatures(tier);

      expect(features.length).toBeGreaterThan(0);

      for (const feature of features) {
        expect(feature.id.length).toBeGreaterThan(0);
        expect(feature.name.length).toBeGreaterThan(0);
        expect(feature.path.startsWith("M")).toBe(true);
      }
    },
  );

  /*
   * All of the files share a viewBox so the map can swap and stack them under
   * a live frame without every coastline shifting — and so a pin projected at
   * runtime lands on the outline in any of them.
   */
  test("every tier shares the runtime projection's viewBox", () => {
    for (const tier of GEOMETRY_TIERS) {
      const file: { viewBox: string } = JSON.parse(
        readSource(GEOMETRY_FILES[tier]),
      ) as { viewBox: string };

      expect(file.viewBox).toBe(ROBINSON_VIEW_BOX);
    }
  });

  test("the detail tier is the richer of the two", async () => {
    const overview: Array<GeometryFeature> =
      await loadGeometryFeatures("overview");
    const detail: Array<GeometryFeature> = await loadGeometryFeatures("detail");

    const totalPathLength: (features: Array<GeometryFeature>) => number = (
      features: Array<GeometryFeature>,
    ): number => {
      return features.reduce(
        (total: number, feature: GeometryFeature): number => {
          return total + feature.path.length;
        },
        0,
      );
    };

    expect(totalPathLength(detail)).toBeGreaterThan(totalPathLength(overview));
  });
});

describe("getCachedGeometryFeatures", () => {
  test("reports null for a tier nothing has loaded yet", () => {
    /*
     * Exercised through a tier name that is not a real one: the real slots
     * are populated by the tests above, and the loader is a module-level
     * singleton that cannot be reset between them.
     */
    expect(getCachedGeometryFeatures("not-a-tier" as GeometryTier)).toBeNull();
  });
});
