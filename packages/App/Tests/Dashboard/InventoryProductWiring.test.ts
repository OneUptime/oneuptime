import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { pageRoutesIn, routeMapPath, routesAt } from "../Helpers/PageRoutes";

/*
 * The Inventory product was previously shipped as "Entities": four routes, one
 * table, one detail page, and — critically — a navbar entry that was commented
 * out, so the only way to reach it was to already know the URL. This file pins
 * the wiring that makes it a reachable product, because every piece of it is
 * the sort of thing that breaks silently:
 *
 *   - a missing navbar entry hides the product rather than erroring,
 *   - a route declared in PageMap but never mounted renders a blank page,
 *   - a side-menu link to a route with no breadcrumbs renders a bare header,
 *   - a locale missing the nav key falls back to the raw key string.
 *
 * The App suite runs in a plain Node environment with no React renderer and
 * cannot import the dashboard's route modules (they reach for browser
 * globals), so these are source-level invariants, following the same pattern
 * as EmptyResourceInventoryPages.test.ts. Whitespace is squashed so Prettier
 * can reflow without making the tests brittle.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

type ReadSourceFunction = (...segments: Array<string>) => string;

const readSource: ReadSourceFunction = (...segments: Array<string>): string => {
  return fs.readFileSync(path.join(DASHBOARD_SRC, ...segments), "utf8");
};

type SquashFunction = (source: string) => string;

const squash: SquashFunction = (source: string): string => {
  return source.replace(/\s+/g, " ");
};

/** All whitespace removed, for assertions Prettier would otherwise reflow. */
const dense: SquashFunction = (source: string): string => {
  return source.replace(/\s+/g, "");
};

/** The PageMap keys the product is built from. */
const INVENTORY_PAGE_KEYS: ReadonlyArray<string> = [
  "INVENTORY_ROOT",
  "INVENTORY",
  "INVENTORY_ITEMS",
  "INVENTORY_ARCHIVED",
  "INVENTORY_DOCUMENTATION",
  "INVENTORY_SETTINGS_CUSTOM_FIELDS",
  "INVENTORY_VIEW_ROOT",
  "INVENTORY_VIEW",
  "INVENTORY_VIEW_RELATIONSHIPS",
  "INVENTORY_VIEW_LOGS",
  "INVENTORY_VIEW_TRACES",
  "INVENTORY_VIEW_METRICS",
  "INVENTORY_VIEW_PROFILES",
  "INVENTORY_VIEW_EXCEPTIONS",
  "INVENTORY_VIEW_TELEMETRY",
  "INVENTORY_VIEW_CUSTOM_FIELDS",
  "INVENTORY_VIEW_INCIDENTS",
  "INVENTORY_VIEW_ALERTS",
  "INVENTORY_VIEW_SCHEDULED_MAINTENANCE",
  "INVENTORY_VIEW_AUDIT_LOGS",
  "INVENTORY_VIEW_SETTINGS",
  "INVENTORY_VIEW_DELETE",
];

/** Keys that name a real, navigable page (so they need breadcrumbs). */
const NAVIGABLE_PAGE_KEYS: ReadonlyArray<string> = INVENTORY_PAGE_KEYS.filter(
  (key: string): boolean => {
    return key !== "INVENTORY_ROOT" && key !== "INVENTORY_VIEW_ROOT";
  },
);

describe("the old Entities product is gone, not merely hidden", () => {
  test.each([
    ["Pages", "Entities"],
    ["Components", "Entities"],
  ])("the %s/%s directory no longer exists", (...segments: Array<string>) => {
    expect(fs.existsSync(path.join(DASHBOARD_SRC, ...segments))).toBe(false);
  });

  test("EntitiesRoutes.tsx is gone", () => {
    expect(
      fs.existsSync(path.join(DASHBOARD_SRC, "Routes", "EntitiesRoutes.tsx")),
    ).toBe(false);
  });

  test("no ENTITIES_* PageMap key survives", () => {
    /*
     * A leftover key is a route nothing mounts: reachable by URL, renders
     * nothing. The old product's keys were ENTITIES, ENTITIES_ROOT,
     * ENTITIES_VIEW and ENTITIES_VIEW_ROOT. Security Events' old Entities
     * address (SECURITY_EVENTS_ENTITIES), which opens Entity Risk, is
     * mounted, and is not one of them.
     */
    expect(readSource("Utils", "PageMap.ts")).not.toMatch(
      /^\s*ENTITIES\w*\s*=/m,
    );
  });

  test("RouteMap no longer serves anything under /entities", () => {
    /*
     * The old product sat right under the project: /dashboard/:projectId/
     * entities, and the pages under it. Security Events' own entity pages
     * live under Security Events' address (security-events/entities, and a
     * case's cases/:id/entities), and are not it.
     */
    const routeMap: string = readSource("Utils", "RouteMap.ts");

    expect(routeMap).not.toMatch(
      /\/dashboard\/\$\{RouteParams\.ProjectID\}\/entities/,
    );
    expect(routeMap).not.toMatch(/\/dashboard\/:projectId\/entities/);
  });
});

describe("PageMap declares the product", () => {
  const pageMap: string = readSource("Utils", "PageMap.ts");

  test.each(INVENTORY_PAGE_KEYS)("%s is declared", (key: string) => {
    expect(pageMap).toContain(`${key} = "${key}"`);
  });
});

describe("RouteMap gives every page a URL", () => {
  const routeMap: string = squash(readSource("Utils", "RouteMap.ts"));

  test.each(INVENTORY_PAGE_KEYS)("%s has a route", (key: string) => {
    expect(routeMap).toContain(`[PageMap.${key}]: new Route(`);
  });

  test("the product is mounted at /inventory", () => {
    expect(routeMap).toContain("/inventory/*");
  });

  test("detail pages sit under /inventory/item", () => {
    /*
     * A detail route directly beneath the product root would let an id
     * shadow a list page — /inventory/overview would be ambiguous with
     * /inventory/:modelId.
     */
    expect(routeMap).toContain("[PageMap.INVENTORY_VIEW]: `item/");
  });

  test("the view root is the view route minus its id segment", () => {
    /*
     * ModelTable appends a row id to viewPageRoute, so a view root that
     * still carried the `:modelId` segment would send every "View" click to
     * a 404.
     */
    const start: number = routeMap.indexOf(
      "[PageMap.INVENTORY_VIEW_ROOT]: new Route(",
    );

    expect(start).toBeGreaterThan(-1);

    const declaration: string = routeMap.slice(start, start + 160);

    expect(declaration).toContain("/inventory/item`");
    expect(declaration).not.toContain("ModelID");
  });
});

describe("every route is actually mounted", () => {
  const routes: string = squash(readSource("Routes", "InventoryRoutes.tsx"));

  test.each(NAVIGABLE_PAGE_KEYS)(
    "%s is rendered by a PageRoute",
    (key: string) => {
      expect(routes).toContain(`RouteMap[PageMap.${key}]`);
    },
  );

  test("the product root renders the Overview by default", () => {
    // Otherwise a link to /inventory lands on a blank layout.
    expect(routes).toContain("<PageRoute index element={ <InventoryOverview");
  });

  test("the detail routes are nested under the item view layout", () => {
    expect(routes).toContain("element={<InventoryItemViewLayout");
  });

  test("the bare item prefix redirects to the item list", () => {
    /*
     * INVENTORY_VIEW_ROOT is a ModelTable prefix, not a mounted page. An old
     * breadcrumb or hand-written /inventory/item URL must not render blank.
     */
    expect(routes).toContain('<PageRoute path="item" element={ <Navigate');
    expect(routes).toContain("RouteMap[PageMap.INVENTORY_ITEMS]");
  });

  test("AllRoutes exports the product and no longer exports the old one", () => {
    const allRoutes: string = readSource("Routes", "AllRoutes.tsx");

    expect(allRoutes).toContain(
      'export { default as InventoryRoutes } from "./InventoryRoutes";',
    );
    expect(allRoutes).not.toContain("EntitiesRoutes");
  });

  test("App.tsx mounts the product router at the product root", () => {
    const app: string = squash(readSource("App.tsx"));

    expect(
      routesAt(
        pageRoutesIn(path.join(DASHBOARD_SRC, "App.tsx")),
        routeMapPath("INVENTORY_ROOT"),
      ),
    ).toEqual([
      {
        path: routeMapPath("INVENTORY_ROOT"),
        element: "<InventoryRoutes {...commonPageProps} />",
      },
    ]);
    expect(app).not.toContain("EntitiesRoutes");
  });
});

describe("every navigable page has breadcrumbs", () => {
  const breadcrumbs: string = squash(
    readSource("Utils", "Breadcrumbs", "InventoryBreadcrumbs.ts"),
  );

  test.each(NAVIGABLE_PAGE_KEYS)("%s has a breadcrumb trail", (key: string) => {
    expect(breadcrumbs).toContain(`PageMap.${key}`);
  });

  test("detail trails use the explicit safe-link builder", () => {
    /*
     * The generic depth builder cannot know that /inventory/item is only a
     * ModelTable prefix. Explicit links keep every detail breadcrumb away
     * from that blank route.
     */
    expect(breadcrumbs).toContain("buildInventoryItemBreadcrumbLinks");
    expect(breadcrumbs).toContain("RouteMap[PageMap.INVENTORY]");
    expect(breadcrumbs).toContain("Navigation.getBreadcrumbRoute(4)");
  });

  test("the breadcrumb module is exported from the barrel", () => {
    /*
     * The layouts import `getInventoryBreadcrumbs` from the barrel; an
     * unexported module compiles fine everywhere except the import site.
     */
    expect(readSource("Utils", "Breadcrumbs", "index.ts")).toContain(
      './InventoryBreadcrumbs"',
    );
  });
});

describe("the side menu reaches the whole product", () => {
  const sideMenu: string = squash(
    readSource("Pages", "Inventory", "SideMenu.tsx"),
  );

  test.each([
    "INVENTORY",
    "INVENTORY_ITEMS",
    "INVENTORY_DOCUMENTATION",
    "TOPOLOGY",
  ])("links to %s", (key: string) => {
    expect(sideMenu).toContain(`RouteMap[PageMap.${key}]`);
  });

  test("offers the stale drill-down as a first-class destination", () => {
    expect(sideMenu).toContain("staleOnly: true");
  });

  test("builds its scoped links through the shared scope builder", () => {
    // A hand-written query string here is how the params drift apart.
    expect(sideMenu).toContain("buildInventoryScopeQueryString");
  });

  test("the item side menu links to every detail tab", () => {
    const itemSideMenu: string = squash(
      readSource("Pages", "Inventory", "View", "SideMenu.tsx"),
    );

    for (const key of [
      "INVENTORY_VIEW",
      "INVENTORY_VIEW_RELATIONSHIPS",
      "INVENTORY_VIEW_CUSTOM_FIELDS",
      "INVENTORY_VIEW_LOGS",
      "INVENTORY_VIEW_TRACES",
      "INVENTORY_VIEW_METRICS",
      "INVENTORY_VIEW_PROFILES",
      "INVENTORY_VIEW_EXCEPTIONS",
      "INVENTORY_VIEW_INCIDENTS",
      "INVENTORY_VIEW_ALERTS",
      "INVENTORY_VIEW_SCHEDULED_MAINTENANCE",
      "INVENTORY_VIEW_AUDIT_LOGS",
      "INVENTORY_VIEW_SETTINGS",
      "INVENTORY_VIEW_DELETE",
    ]) {
      expect(itemSideMenu).toContain(`RouteMap[PageMap.${key}]`);
    }

    expect(itemSideMenu).not.toContain(
      "RouteMap[PageMap.INVENTORY_VIEW_TELEMETRY]",
    );
  });

  test("Settings and Delete live in View for every inventory item", () => {
    /*
     * Lifecycle actions need the item's full identity and source context — in
     * particular the source-aware delete caveat — so they belong on the detail
     * page rather than in a context-free table action menu.
     */
    const itemSideMenu: string = squash(
      readSource("Pages", "Inventory", "View", "SideMenu.tsx"),
    );

    expect(itemSideMenu).toContain("INVENTORY_VIEW_SETTINGS");
    expect(itemSideMenu).toContain("INVENTORY_VIEW_DELETE");
    expect(itemSideMenu).not.toContain("props.canEdit");
  });

  describe("the item detail sections", () => {
    const itemSideMenu: string = readSource(
      "Pages",
      "Inventory",
      "View",
      "SideMenu.tsx",
    );

    const section: (title: string, nextTitle?: string) => string = (
      title: string,
      nextTitle?: string,
    ): string => {
      const start: number = itemSideMenu.indexOf(`title: "${title}"`);
      const end: number = nextTitle
        ? itemSideMenu.indexOf(`title: "${nextTitle}"`, start + 1)
        : itemSideMenu.indexOf("  ];", start);

      expect(start).toBeGreaterThan(-1);
      expect(end).toBeGreaterThan(start);

      return itemSideMenu.slice(start, end);
    };

    const itemTitles: (sectionSource: string) => Array<string> = (
      sectionSource: string,
    ): Array<string> => {
      return Array.from(
        sectionSource.matchAll(/link:\s*\{\s*title:\s*"([^"]+)"/g),
        (match: RegExpMatchArray): string => {
          return match[1] as string;
        },
      );
    };

    test("Operations contains only live operational activity", () => {
      const operations: string = section("Operations", "Advanced");

      expect(itemTitles(operations)).toEqual([
        "Incidents",
        "Alerts",
        "Scheduled Maintenance",
      ]);
      expect(operations).not.toContain("INVENTORY_VIEW_AUDIT_LOGS");
    });

    test("Advanced contains Settings, Audit Logs, and Delete Item in that order", () => {
      const advanced: string = section("Advanced");

      expect(itemTitles(advanced)).toEqual([
        "Settings",
        "Audit Logs",
        "Delete Item",
      ]);
    });

    test("the Audit Logs destination is declared exactly once", () => {
      expect(
        itemSideMenu.match(/PageMap\.INVENTORY_VIEW_AUDIT_LOGS/g),
      ).toHaveLength(1);
    });

    test("the Advanced Audit Logs item keeps its route, item scope, and icon", () => {
      const advanced: string = section("Advanced");
      const auditStart: number = advanced.indexOf('title: "Audit Logs"');
      const deleteStart: number = advanced.indexOf('title: "Delete Item"');

      expect(auditStart).toBeGreaterThan(-1);
      expect(deleteStart).toBeGreaterThan(auditStart);

      const auditItem: string = squash(advanced.slice(auditStart, deleteStart));

      expect(auditItem).toContain(
        "RouteMap[PageMap.INVENTORY_VIEW_AUDIT_LOGS] as Route",
      );
      expect(auditItem).toContain("{ modelId: props.modelId }");
      expect(auditItem).toContain("icon: IconProp.ClipboardDocumentList");
    });
  });

  test("the detail layout does not hide lifecycle navigation", () => {
    const layout: string = squash(
      readSource("Pages", "Inventory", "View", "Layout.tsx"),
    );

    expect(layout).toContain("<SideMenu modelId={modelId}");
    expect(layout).not.toContain("canEdit");
  });
});

describe("the navbar link exists and is not commented out", () => {
  /*
   * The nav catalog moved out of NavBar.tsx into the shared
   * useDashboardNavigationItems hook so the command palette and the navbar
   * read one source of truth — the Inventory entry is pinned there now.
   */
  const navBarRaw: string = readSource("Utils", "NavigationItems.tsx");
  const navBar: string = squash(navBarRaw);

  test("there is a live Inventory entry", () => {
    expect(dense(navBarRaw)).toContain('t("navbar.items.inventoryTitle"');
    expect(dense(navBarRaw)).toContain('t("navbar.items.inventoryDescription"');
  });

  test("the entry routes to the product", () => {
    expect(navBar).toContain("RouteMap[PageMap.INVENTORY] as Route");
  });

  test("every page of Inventory keeps the entry highlighted", () => {
    /*
     * The whole /inventory area lights the entry - the item list and an
     * item, and Archived, Documentation and Settings too - not only the
     * pages it once listed one by one. NavBarNamesTheCurrentProduct (Common
     * tests) walks every one of those pages.
     */
    expect(dense(navBarRaw)).toContain(
      "activeRoute:RouteMap[PageMap.INVENTORY_ROOT],",
    );
  });

  test("no commented-out Entities entry is left behind", () => {
    expect(navBarRaw).not.toContain("entitiesTitle");
    expect(navBarRaw).not.toContain("PageMap.ENTITIES");
  });

  test("the entry is not inside a block comment", () => {
    /*
     * The bug this replaces: the entry existed, fully written, wrapped in
     * `/* ... *\/`. Stripping comments before searching is the only way to
     * tell the two states apart.
     */
    const withoutComments: string = squash(
      navBarRaw
        .replace(/\/\*[\s\S]*?\*\//g, " ")
        .replace(/(^|[^:])\/\/[^\n]*/g, "$1"),
    );

    expect(withoutComments).toContain('t("navbar.items.inventoryTitle"');
  });
});

describe("the navbar entry is translated everywhere", () => {
  const LOCALES_DIR: string = path.join(DASHBOARD_SRC, "Locales");

  const localeFiles: Array<string> = fs
    .readdirSync(LOCALES_DIR)
    .filter((file: string): boolean => {
      return file.endsWith(".json");
    });

  test("there are locale files to check", () => {
    expect(localeFiles.length).toBeGreaterThan(1);
  });

  test.each(localeFiles)(
    "%s carries the inventory nav keys",
    (file: string) => {
      const contents: Record<string, any> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIR, file), "utf8"),
      );

      const items: Record<string, string> = contents["navbar"]?.["items"] || {};

      expect(typeof items["inventoryTitle"]).toBe("string");
      expect(items["inventoryTitle"]!.length).toBeGreaterThan(0);
      expect(typeof items["inventoryDescription"]).toBe("string");
      expect(items["inventoryDescription"]!.length).toBeGreaterThan(0);
    },
  );

  test.each(localeFiles)(
    "%s no longer carries the old entities keys",
    (file: string) => {
      const contents: Record<string, any> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIR, file), "utf8"),
      );

      const items: Record<string, string> = contents["navbar"]?.["items"] || {};

      expect(items["entitiesTitle"]).toBeUndefined();
      expect(items["entitiesDescription"]).toBeUndefined();
    },
  );
});

describe("cross-links from other products point at the new routes", () => {
  test("the topology panel opens the inventory detail page", () => {
    const panel: string = squash(
      readSource("Components", "Topology", "EntityDetailPanel.tsx"),
    );

    expect(panel).toContain("RouteMap[PageMap.INVENTORY_VIEW]");
    expect(panel).not.toContain("PageMap.ENTITIES_VIEW");
  });
});
