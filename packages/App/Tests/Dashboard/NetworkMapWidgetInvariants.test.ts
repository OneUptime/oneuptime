import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";
import { SITE_HEALTH_COLORS } from "../../FeatureSet/Dashboard/src/Components/NetworkSite/SiteHealth";

/*
 * The Network Map widget's renderer is a React component, and the App suite
 * runs in a plain Node environment with no renderer — so the invariants that
 * cannot be expressed against NetworkMapWidgetData (which is pure and tested
 * directly) are pinned against the source, the same way
 * NetworkSitePageInvariants pins the Network Site pages.
 *
 * Every assertion here corresponds to something that would ship broken and
 * look fine: a widget that renders nowhere, a column that is about to be
 * dropped from the schema, an unbounded fetch, or a public dashboard that
 * silently serves data no widget on it displays.
 */

const APP_ROOT: string = path.join(__dirname, "..", "..");
const COMMON_ROOT: string = path.join(APP_ROOT, "..", "Common");

const DASHBOARD_SRC: string = path.join(
  APP_ROOT,
  "FeatureSet",
  "Dashboard",
  "src",
);

function squash(text: string): string {
  return text.replace(/\s+/g, " ");
}

function readApp(...relativeParts: Array<string>): string {
  return squash(
    fs.readFileSync(path.join(DASHBOARD_SRC, ...relativeParts), "utf8"),
  );
}

function readCommon(...relativeParts: Array<string>): string {
  return squash(
    fs.readFileSync(path.join(COMMON_ROOT, ...relativeParts), "utf8"),
  );
}

/*
 * The same source with its comments removed. An assertion that a piece of
 * code is ABSENT has to read the code, not the commentary — the comment
 * explaining why role="img" is wrong would otherwise fail the very test
 * that checks it is gone.
 */
function readAppCode(...relativeParts: Array<string>): string {
  const raw: string = fs.readFileSync(
    path.join(DASHBOARD_SRC, ...relativeParts),
    "utf8",
  );
  return squash(
    raw.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\/\/.*$/gm, " "),
  );
}

const WIDGET: Array<string> = [
  "Components",
  "Dashboard",
  "Components",
  "DashboardNetworkMapComponent.tsx",
];

// Its map, and the page's: each draws the same pieces.
const WIDGET_PICTURE: Array<string> = [
  "Components",
  "Dashboard",
  "Components",
  "NetworkMapWidgetPicture.tsx",
];
const PAGE_MAP: Array<string> = ["Components", "NetworkSite", "SiteGeoMap.tsx"];
const MAP_MARKS: Array<string> = [
  "Components",
  "NetworkSite",
  "SiteMapMarks.tsx",
];

describe("Network Map widget wiring", () => {
  /*
   * Four registries have to agree or the widget is unreachable, and NONE of
   * them is a compile error: the enum member, the settings-argument
   * registry, the "add widget" factory switch, and the render dispatch. A
   * missing render branch in particular fails silently — the widget adds
   * fine and draws a blank card.
   */
  test("the component type is declared once in the shared enum", () => {
    expect(
      readCommon("Types", "Dashboard", "DashboardComponentType.ts"),
    ).toContain("NetworkMap = `NetworkMap`");
  });

  test("the settings registry resolves the widget instead of throwing", () => {
    const source: string = readCommon(
      "Utils",
      "Dashboard",
      "Components",
      "Index.ts",
    );

    expect(source).toContain(
      "if (dashboardComponentType === DashboardComponentType.NetworkMap)",
    );
    expect(source).toContain(
      "DashboardNetworkMapComponentUtil.getComponentConfigArguments()",
    );
  });

  test("the toolbar knows how to create one", () => {
    const source: string = readApp(
      "Components",
      "Dashboard",
      "DashboardView.tsx",
    );

    expect(source).toContain("case DashboardComponentType.NetworkMap:");
    expect(source).toContain(
      "DashboardNetworkMapComponentUtil.getDefaultComponent()",
    );
    expect(source).toContain("createDefaultDashboardComponent(componentType)");
  });

  test("the canvas actually renders one", () => {
    const source: string = readApp(
      "Components",
      "Dashboard",
      "Components",
      "DashboardBaseComponent.tsx",
    );

    expect(source).toContain(
      "[DashboardComponentType.NetworkMap]: DashboardNetworkMapComponent,",
    );
    // The registry is only reachable if the canvas still dispatches through it.
    expect(source).toContain("WIDGET_BY_TYPE[component.componentType]");
  });

  test("the widget picker lists it under Network in Infrastructure", () => {
    const source: string = readApp(
      "Components",
      "Dashboard",
      "Toolbar",
      "WidgetCatalog.ts",
    );

    expect(source).toContain(
      'name: "Network", group: WidgetCategoryGroup.Infrastructure',
    );
    expect(source).toContain("type: DashboardComponentType.NetworkMap");
  });
});

describe("Network Map widget data access", () => {
  /*
   * NetworkSite.siteType is DEPRECATED — the pre-lookup-table string kept
   * only so the BackfillNetworkSiteTypes migration can read it, and dropped
   * in a follow-up PR. Reading it here compiles and works today and goes
   * blank the day the column is removed, on BOTH the private and the public
   * path. The type NAME lives on the networkSiteType relation.
   */
  test("reads the site type from the relation, never from the deprecated column", () => {
    const widget: string = readAppCode(...WIDGET);

    expect(widget).toContain("networkSiteType: { name: true, }");
    expect(widget).toContain("row.networkSiteType?.name");
    expect(widget).not.toContain("siteType: true");
    expect(widget).not.toContain("row.siteType");
  });

  test("the Rust server mounts the public dashboard resource-list endpoint", () => {
    const rustDashboards: string = readRustModuleSource(
      path.join(
        APP_ROOT,
        "..",
        "..",
        "rust",
        "crates",
        "ou-domain-platform",
        "src",
        "dashboards_integrations",
      ),
    );

    expect(rustDashboards).toContain(
      '"/dashboard/resource-list/{dashboardId}/{resourceType}"',
    );
    expect(rustDashboards).toContain("async fn dashboard_resource_list(");
  });

  /*
   * "Down" has to mean whatever THIS project marked as a non-operational
   * state. Filtering on a hardcoded status id or name would be wrong in any
   * project that renamed its statuses.
   */
  test("filters by the joined operational flag rather than a hardcoded status", () => {
    const widget: string = readApp(...WIDGET);

    expect(widget).toContain(
      '(query as Record<string, unknown>)["currentMonitorStatus"] = { isOperationalState: false, };',
    );
    expect(widget).toContain(
      '(query as Record<string, unknown>)["currentMonitorStatus"] = { isOperationalState: true, };',
    );
  });

  /*
   * A map is only readable while its markers can be told apart, and the
   * fetch is a plain list query. An unbounded limit on a large estate is a
   * slow endpoint AND an unreadable tile.
   */
  /*
   * The cap is asked for PLUS ONE and the extra row dropped before drawing.
   * Requesting exactly the cap makes "a project with exactly 250 sites"
   * indistinguishable from "a project with 2,000" — both come back full —
   * and the widget would then tell the first one that sites are hidden from
   * it.
   */
  test("caps the fetch, and can tell a full page from a truncated one", () => {
    const widget: string = readApp(...WIDGET);

    expect(widget).toContain("limit: maxSites + 1,");
    expect(widget).toContain("rows: listResult.data.slice(0, maxSites),");
    expect(widget).toContain("isTruncated: listResult.data.length > maxSites,");
  });

  /*
   * The settings form stores a number field's value as a STRING, so a
   * widget that type-tests it silently ignores whatever the user typed. The
   * coercion lives in the view model where it is unit-tested.
   */
  test("coerces the Max Sites setting instead of type-testing it", () => {
    const widget: string = readAppCode(...WIDGET);

    expect(widget).toContain("resolveNetworkMapMaxSites(");
    expect(widget).not.toContain('typeof args.maxSites === "number"');
  });

  /*
   * The widget must go through the public-dashboard proxy, and the resource
   * key it names must exist on both sides — the client union and the server
   * registry. A mismatch is a runtime "Unsupported dashboard resource type".
   */
  test("routes through the public-dashboard resource proxy under a registered key", () => {
    const widget: string = readApp(...WIDGET);
    const rustDashboards: string = readRustModuleSource(
      path.join(
        APP_ROOT,
        "..",
        "..",
        "rust",
        "crates",
        "ou-domain-platform",
        "src",
        "dashboards_integrations",
      ),
    );

    expect(widget).toContain("DashboardResourceList.getRequestOptions(");
    expect(widget).toContain(
      '"network-site", { componentId: props.componentId, variables: props.variables, }',
    );
    expect(
      readApp("Components", "Dashboard", "Utils", "DashboardResourceList.ts"),
    ).toContain('| "network-site"');
    expect(rustDashboards).toContain(
      '"/dashboard/resource-list/{dashboardId}/{resourceType}"',
    );
  });
});

describe("Network Map widget rendering", () => {
  /*
   * Every decision the map makes about geometry, clustering and color lives
   * in the react-free view model, which is where it can be tested. A
   * renderer that starts projecting or clustering inline is a renderer whose
   * behaviour nothing covers.
   */
  test("keeps every geometry and color decision in the pure view model", () => {
    const widget: string = readApp(...WIDGET);

    expect(widget).toContain("./NetworkMapWidgetData");
    expect(widget).toContain("buildNetworkMapMarkers");
    expect(widget).toContain("fitNetworkMapViewport");
    // No projection, clustering or palette arithmetic in the components.
    for (const code of [widget, readApp(...WIDGET_PICTURE)]) {
      expect(code).not.toContain("projectRobinson");
      expect(code).not.toContain("clusterPoints");
      expect(code).not.toContain("layoutMapMarkers");
      expect(code).not.toContain("healthOfSites");
    }
  });

  /*
   * The widget and the full Network Map show the same sites. Each had a
   * palette, a legend and names of its own for them, and a fix to one left
   * the other telling a different story (#22003). Now one set of pieces draws
   * both: the outlines, the markers in the color of their health, their names
   * and threads, the card and the list of a marker, and the legend.
   */
  test("the widget and the Network Map page are drawn by the same pieces", () => {
    for (const map of [WIDGET_PICTURE, PAGE_MAP]) {
      const code: string = readAppCode(...map);
      for (const piece of [
        "<MapBackdrop",
        "<MarkerShape",
        "<MarkerThread",
        "<MarkerName",
        "<SiteMarkerCard",
        "<SiteMarkerList",
      ]) {
        expect({
          map: map.join("/"),
          piece,
          used: code.includes(piece),
        }).toEqual({ map: map.join("/"), piece, used: true });
      }
    }
    for (const map of [WIDGET, PAGE_MAP]) {
      expect(readAppCode(...map)).toContain("<SiteHealthLegend");
    }
  });

  test("a marker's color is its health's, written in one place", () => {
    expect(readAppCode(...MAP_MARKS)).toContain(
      "SITE_HEALTH_COLORS[marker.health]",
    );
    for (const file of [WIDGET, WIDGET_PICTURE, PAGE_MAP, MAP_MARKS]) {
      const code: string = readAppCode(...file);
      for (const color of Object.values(SITE_HEALTH_COLORS)) {
        expect(code).not.toContain(color);
      }
    }
  });

  /*
   * A red dot two pixels across on a map of two hundred green ones is not
   * information anybody reads. The count above the map is what makes an
   * outage legible at dashboard distance.
   */
  test("prints how many sites are offline or degraded above the map, not just colors them", () => {
    const widget: string = readApp(...WIDGET);

    // The line above the map, drawn by the header every widget shares.
    expect(widget).toContain(
      "summary={describeNetworkMapHealth(sites, translator)}",
    );
    expect(widget).toContain('summaryTestId="network-map-widget-summary"');
  });

  test("prints a coverage line that admits what the map is not showing", () => {
    const widget: string = readApp(...WIDGET);

    expect(widget).toContain("describeNetworkMapCoverage");
    expect(widget).toContain("unplacedCount: parsed.unplacedCount");
    expect(widget).toContain("isTruncated: fetched.isTruncated");
    expect(widget).toContain('data-testid="network-map-widget-coverage"');
  });

  /*
   * Markers, strokes and names are UI, not geography: sized in screen units,
   * which are the same number of pixels on the page and in every widget. A
   * size divided by anything else - the widget once used the zoom, a 960th of
   * its own width - draws names at 5px in a small widget (#22004).
   */
  test("sizes markers, strokes and names in screen units", () => {
    const marks: string = readAppCode(...MAP_MARKS);

    expect(marks).toContain("(marker.screenRadius + outset) / scale");
    expect(marks).toContain("props.ink.width / props.scale");
    expect(marks).not.toContain("zoom");
    for (const map of [WIDGET, PAGE_MAP]) {
      expect(readAppCode(...map)).toContain(
        "const scale: number = mapScale(viewport, box);",
      );
    }
  });

  /*
   * The collision pass reserves a box for each name at an exact offset, built
   * from LABEL_FONT_SIZE and a character's width at weight 600, and hands the
   * offset back on the placement. A renderer that derived its own, or painted
   * a name larger or heavier, would draw outside the box the pass approved,
   * and the overlap would look deliberate.
   */
  test("names are drawn where, and as large as, the collision pass measured", () => {
    const marks: string = readAppCode(...MAP_MARKS);
    const name: string = marks
      .slice(marks.indexOf("export const MarkerName"))
      .split("<text")[1]!
      .split("{marker.label}")[0]!;

    expect(name).toContain("x={marker.x + placement.offsetX / scale}");
    expect(name).toContain("y={marker.y + placement.offsetY / scale}");
    expect(name).toContain("textAnchor={placement.textAnchor}");
    expect(name).toContain("fontSize={LABEL_FONT_SIZE / scale}");
    expect(name).toContain("fontWeight={600}");
    expect(marks).not.toContain("LABEL_GAP");
  });

  /*
   * Sites on near-identical coordinates used to lose every name but the
   * first: there was nowhere to put the others that was clear of the
   * neighbours. They are now pushed off their marker instead, which is only
   * honest while each one keeps a thread back to the marker it names.
   */
  test("a name pushed off its marker keeps a thread back to it", () => {
    const marks: string = readAppCode(...MAP_MARKS);

    expect(marks).toContain("placement.leaderLine && threadInk ? (");
    expect(marks).toContain("x1={marker.x + placement.leaderLine.x1 / scale}");
    expect(marks).toContain("y2={marker.y + placement.leaderLine.y2 / scale}");
    expect(readAppCode(...WIDGET_PICTURE)).toContain(
      'threadInk={labelThreadInk(ink.labelThreads, "idle")}',
    );
  });

  test("offers the same empty-state copy in both view modes", () => {
    const widget: string = readApp(...WIDGET);

    expect(widget).toContain("const EMPTY_MESSAGE: string =");
    // Once as the list widget's prop, once in the map's own empty panel.
    expect(widget.split("EMPTY_MESSAGE").length - 1).toBeGreaterThanOrEqual(3);
  });
});
