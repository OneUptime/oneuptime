import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { pageRoutesIn, routeMapPath, routesAt } from "../Helpers/PageRoutes";

/*
 * The Databases product is a lazy-loaded route group like Cloud / Podman: a
 * product Layout (list, archived list, install guide, owner / label rules)
 * plus a per-database View layout with telemetry, activity and settings
 * pages. Every piece of that wiring fails silently rather than loudly:
 *
 *   - a missing navbar entry hides the product rather than erroring,
 *   - a route declared in PageMap but never mounted renders a blank page,
 *   - a View page with no PageRoute is reachable from the side menu but 404s,
 *   - a locale missing the nav key falls back to the raw key string,
 *   - a page that queries telemetry without its key-set guard shows the
 *     whole project's telemetry as the database's own.
 *
 * The App suite runs in plain Node with no renderer and cannot import the
 * dashboard's route modules, so these are source-level invariants in the
 * VMwareProductWiring.test.ts style. Whitespace is squashed (or removed) so
 * Prettier can reflow without breaking them.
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

type TransformFunction = (source: string) => string;

const squash: TransformFunction = (source: string): string => {
  return source.replace(/\s+/g, " ");
};

const dense: TransformFunction = (source: string): string => {
  return source.replace(/\s+/g, "");
};

const stripComments: TransformFunction = (source: string): string => {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|[^:])\/\/[^\n]*/g, "$1");
};

/** Every PageMap key the product is built from. */
const DATABASE_PAGE_KEYS: ReadonlyArray<string> = [
  "DATABASE_ROOT",
  "DATABASE_SERVERS",
  "DATABASE_ARCHIVED",
  "DATABASE_DOCUMENTATION",
  "DATABASE_SETTINGS_LABEL_RULES",
  "DATABASE_SETTINGS_LABEL_RULE_VIEW",
  "DATABASE_SETTINGS_OWNER_RULES",
  "DATABASE_SETTINGS_OWNER_RULE_VIEW",
  "DATABASE_SERVER_VIEW",
  "DATABASE_SERVER_VIEW_METRICS",
  "DATABASE_SERVER_VIEW_LOGS",
  "DATABASE_SERVER_VIEW_TRACES",
  "DATABASE_SERVER_VIEW_INCIDENTS",
  "DATABASE_SERVER_VIEW_ALERTS",
  "DATABASE_SERVER_VIEW_SCHEDULED_MAINTENANCE",
  "DATABASE_SERVER_VIEW_DATA_SECURITY",
  "DATABASE_SERVER_VIEW_COMPLIANCE",
  "DATABASE_SERVER_VIEW_FEED",
  "DATABASE_SERVER_VIEW_OWNERS",
  "DATABASE_SERVER_VIEW_ENDPOINTS",
  "DATABASE_SERVER_VIEW_RECOMMENDATIONS",
  "DATABASE_SERVER_VIEW_AI_INSIGHTS",
  "DATABASE_SERVER_VIEW_AI_LOGS",
  "DATABASE_SERVER_VIEW_AI_AGENT",
  "DATABASE_SERVER_VIEW_SETTINGS",
  "DATABASE_SERVER_VIEW_AUDIT_LOGS",
  "DATABASE_SERVER_VIEW_DOCUMENTATION",
  "DATABASE_SERVER_VIEW_DELETE",
];

/** DATABASE_ROOT is the lazy-route mount (`/databases/*`), not a page. */
const NAVIGABLE_PAGE_KEYS: ReadonlyArray<string> = DATABASE_PAGE_KEYS.filter(
  (key: string): boolean => {
    return key !== "DATABASE_ROOT";
  },
);

/** Every View page module and the PageMap key whose PageRoute renders it. */
const VIEW_PAGES: ReadonlyArray<[string, string]> = [
  ["Overview.tsx", "DATABASE_SERVER_VIEW"],
  ["Metrics.tsx", "DATABASE_SERVER_VIEW_METRICS"],
  ["Logs.tsx", "DATABASE_SERVER_VIEW_LOGS"],
  ["Traces.tsx", "DATABASE_SERVER_VIEW_TRACES"],
  ["Incidents.tsx", "DATABASE_SERVER_VIEW_INCIDENTS"],
  ["Alerts.tsx", "DATABASE_SERVER_VIEW_ALERTS"],
  ["ScheduledMaintenance.tsx", "DATABASE_SERVER_VIEW_SCHEDULED_MAINTENANCE"],
  ["Feed.tsx", "DATABASE_SERVER_VIEW_FEED"],
  ["Owners.tsx", "DATABASE_SERVER_VIEW_OWNERS"],
  ["Endpoints.tsx", "DATABASE_SERVER_VIEW_ENDPOINTS"],
  ["Recommendations.tsx", "DATABASE_SERVER_VIEW_RECOMMENDATIONS"],
  ["Settings.tsx", "DATABASE_SERVER_VIEW_SETTINGS"],
  ["Documentation.tsx", "DATABASE_SERVER_VIEW_DOCUMENTATION"],
  ["AuditLogs.tsx", "DATABASE_SERVER_VIEW_AUDIT_LOGS"],
  ["Delete.tsx", "DATABASE_SERVER_VIEW_DELETE"],
];

/*
 * The database's Security section (Data Security #9547, Compliance #9555):
 * View pages routed like the others, but the section is drawn only once
 * Data Security has read the database, in a project that uses it, so the
 * side menu links them through useResourceDataSecurityMenu's routes rather
 * than RouteMap. ResourceSecurityPagesWiring.test.ts pins both pages for
 * every kind of resource a data store belongs to.
 */
const SECURITY_PAGES: ReadonlyArray<[string, string]> = [
  ["DataSecurity.tsx", "DATABASE_SERVER_VIEW_DATA_SECURITY"],
  ["Compliance.tsx", "DATABASE_SERVER_VIEW_COMPLIANCE"],
];

/*
 * The database's AI section (AI → Insights, AI → Logs, AI → AI agent): thin
 * pages in View/AI that render the generic resource AI components, mounted
 * two path segments deep (ai/insights, ai/logs, ai/agent) under the view
 * layout.
 */
const AI_PAGES: ReadonlyArray<[string, string, string]> = [
  ["Insights.tsx", "DATABASE_SERVER_VIEW_AI_INSIGHTS", "ai/insights"],
  ["Logs.tsx", "DATABASE_SERVER_VIEW_AI_LOGS", "ai/logs"],
  ["Agent.tsx", "DATABASE_SERVER_VIEW_AI_AGENT", "ai/agent"],
];

/** Product-level pages (rendered under Pages/Database/Layout.tsx). */
const PRODUCT_PAGES: ReadonlyArray<[Array<string>, string]> = [
  [["Databases.tsx"], "DATABASE_SERVERS"],
  [["Documentation.tsx"], "DATABASE_DOCUMENTATION"],
  [["Archived.tsx"], "DATABASE_ARCHIVED"],
  [["Settings", "OwnerRules.tsx"], "DATABASE_SETTINGS_OWNER_RULES"],
  [["Settings", "LabelRules.tsx"], "DATABASE_SETTINGS_LABEL_RULES"],
];

describe("PageMap declares the product", () => {
  const pageMap: string = readSource("Utils", "PageMap.ts");

  test.each(DATABASE_PAGE_KEYS)(
    "%s is declared, value === name",
    (key: string) => {
      expect(pageMap).toContain(`${key} = "${key}"`);
    },
  );

  test("every DATABASE_ key is one this suite knows about", () => {
    /*
     * A key added without a row here would escape every assertion below
     * (route, mount, breadcrumb, side menu).
     */
    const declared: Array<string> = Array.from(
      pageMap.matchAll(/^\s*(DATABASE_[A-Z_]+)\s*=\s*"/gm),
    )
      .map((match: RegExpMatchArray): string => {
        return match[1]!;
      })
      .sort();

    expect(declared).toEqual([...DATABASE_PAGE_KEYS].sort());
  });
});

describe("RouteMap gives every page a URL under /databases", () => {
  const routeMapRaw: string = readSource("Utils", "RouteMap.ts");
  const routeMap: string = squash(routeMapRaw);

  test.each(DATABASE_PAGE_KEYS)("%s has a route", (key: string) => {
    expect(routeMap).toContain(`[PageMap.${key}]: new Route(`);
  });

  test("the product is mounted at /dashboard/:projectId/databases/*", () => {
    expect(dense(routeMapRaw)).toContain(
      "[PageMap.DATABASE_ROOT]:newRoute(`/dashboard/${RouteParams.ProjectID}/databases/*`,)",
    );
    expect(dense(routeMapRaw)).toContain(
      "[PageMap.DATABASE_SERVERS]:newRoute(`/dashboard/${RouteParams.ProjectID}/databases`,)",
    );
  });

  test("every routed page resolves through DatabaseRoutePath", () => {
    for (const key of NAVIGABLE_PAGE_KEYS) {
      if (key === "DATABASE_SERVERS") {
        continue;
      }
      expect(dense(routeMapRaw)).toContain(
        `[PageMap.${key}]:newRoute(\`/dashboard/\${RouteParams.ProjectID}/databases/\${DatabaseRoutePath[PageMap.${key}]}\`,)`,
      );
    }
  });

  test.each([
    ["DATABASE_SERVER_VIEW_METRICS", "metrics"],
    ["DATABASE_SERVER_VIEW_LOGS", "logs"],
    ["DATABASE_SERVER_VIEW_TRACES", "traces"],
    ["DATABASE_SERVER_VIEW_INCIDENTS", "incidents"],
    ["DATABASE_SERVER_VIEW_ALERTS", "alerts"],
    ["DATABASE_SERVER_VIEW_SCHEDULED_MAINTENANCE", "scheduled-maintenance"],
    ["DATABASE_SERVER_VIEW_DATA_SECURITY", "data-security"],
    ["DATABASE_SERVER_VIEW_COMPLIANCE", "compliance"],
    ["DATABASE_SERVER_VIEW_FEED", "feed"],
    ["DATABASE_SERVER_VIEW_OWNERS", "owners"],
    ["DATABASE_SERVER_VIEW_ENDPOINTS", "endpoints"],
    ["DATABASE_SERVER_VIEW_RECOMMENDATIONS", "recommendations"],
    ["DATABASE_SERVER_VIEW_SETTINGS", "settings"],
    ["DATABASE_SERVER_VIEW_DOCUMENTATION", "documentation"],
    ["DATABASE_SERVER_VIEW_AUDIT_LOGS", "audit-logs"],
    ["DATABASE_SERVER_VIEW_DELETE", "delete"],
  ])("%s is the view's /%s tab", (key: string, segment: string) => {
    expect(dense(routeMapRaw)).toContain(
      `[PageMap.${key}]:\`\${RouteParams.ModelID}/${segment}\``,
    );
  });

  test("rule view paths extend their list paths and end in the rule id", () => {
    const routePathOf: (key: string) => string = (key: string): string => {
      const match: RegExpMatchArray | null = dense(routeMapRaw).match(
        new RegExp(`\\[PageMap\\.${key}\\]:\`([^\`]*)\`,`),
      );
      expect(match).not.toBeNull();
      return match![1]!;
    };

    for (const [list, view] of [
      ["DATABASE_SETTINGS_LABEL_RULES", "DATABASE_SETTINGS_LABEL_RULE_VIEW"],
      ["DATABASE_SETTINGS_OWNER_RULES", "DATABASE_SETTINGS_OWNER_RULE_VIEW"],
    ]) {
      expect(routePathOf(view!).startsWith(`${routePathOf(list!)}/`)).toBe(
        true,
      );
      expect(routePathOf(view!)).toMatch(/\$\{RouteParams\.ModelID\}$/);
    }
  });
});

describe("every route is actually mounted", () => {
  const routesRaw: string = readSource("Routes", "DatabaseRoutes.tsx");
  const routes: string = squash(routesRaw);

  test.each(NAVIGABLE_PAGE_KEYS)(
    "%s is rendered by a PageRoute",
    (key: string) => {
      expect(dense(routesRaw)).toContain(`RouteMap[PageMap.${key}]`);
    },
  );

  test("the database view renders the Overview by default", () => {
    expect(routes).toContain(
      "<PageRoute index element={ <DatabaseServerOverview",
    );
  });

  test("the view pages are nested under the view layout, the list under the product layout", () => {
    expect(routes).toContain("element={<DatabaseServerViewLayout");
    expect(routes).toContain("element={<DatabaseLayout");
  });

  test.each(VIEW_PAGES)(
    "Pages/Database/View/%s exists and is imported by the routes file for %s",
    (file: string, key: string) => {
      expect(
        fs.existsSync(
          path.join(DASHBOARD_SRC, "Pages", "Database", "View", file),
        ),
      ).toBe(true);
      expect(routes).toContain(
        `from "../Pages/Database/View/${file.replace(/\.tsx$/, "")}"`,
      );
      expect(dense(routesRaw)).toContain(`RouteMap[PageMap.${key}]`);
    },
  );

  test.each(SECURITY_PAGES)(
    "Pages/Database/View/%s exists and is mounted under the view layout for %s",
    (file: string, key: string) => {
      expect(
        fs.existsSync(
          path.join(DASHBOARD_SRC, "Pages", "Database", "View", file),
        ),
      ).toBe(true);
      expect(routes).toContain(
        `from "../Pages/Database/View/${file.replace(/\.tsx$/, "")}"`,
      );
      expect(dense(routesRaw)).toMatch(
        new RegExp(`RouteUtil\\.getLastPathForKey\\(PageMap\\.${key},?\\)`),
      );
      expect(dense(routesRaw)).toContain(`RouteMap[PageMap.${key}]asRoute`);
    },
  );

  test.each(PRODUCT_PAGES)(
    "Pages/Database/%s exists and is routed for %s",
    (segments: Array<string>, key: string) => {
      expect(
        fs.existsSync(
          path.join(DASHBOARD_SRC, "Pages", "Database", ...segments),
        ),
      ).toBe(true);
      expect(routes).toContain(
        `from "../Pages/Database/${segments.join("/").replace(/\.tsx$/, "")}"`,
      );
      expect(dense(routesRaw)).toContain(`RouteMap[PageMap.${key}]`);
    },
  );

  test("no View page on disk is left unrouted", () => {
    const onDisk: Array<string> = fs
      .readdirSync(path.join(DASHBOARD_SRC, "Pages", "Database", "View"))
      .filter((file: string): boolean => {
        return (
          file.endsWith(".tsx") &&
          file !== "Layout.tsx" &&
          file !== "SideMenu.tsx"
        );
      })
      .sort();

    expect(onDisk).toEqual(
      [...VIEW_PAGES, ...SECURITY_PAGES]
        .map((entry: [string, string]): string => {
          return entry[0];
        })
        .sort(),
    );
  });

  test("the rule view routes pass their rule model", () => {
    expect(dense(routesRaw)).toContain(
      "pageRoute={RouteMap[PageMap.DATABASE_SETTINGS_LABEL_RULE_VIEW]asRoute}ruleViewModelType={DatabaseServerLabelRule}",
    );
    expect(dense(routesRaw)).toContain(
      "pageRoute={RouteMap[PageMap.DATABASE_SETTINGS_OWNER_RULE_VIEW]asRoute}ruleViewModelType={DatabaseServerOwnerRule}",
    );
  });

  test("AllRoutes exports the product", () => {
    expect(readSource("Routes", "AllRoutes.tsx")).toContain(
      'export { default as DatabaseRoutes } from "./DatabaseRoutes";',
    );
  });

  test("App.tsx lazy-loads the product router and mounts it at the product root", () => {
    expect(
      routesAt(
        pageRoutesIn(path.join(DASHBOARD_SRC, "App.tsx")),
        routeMapPath("DATABASE_ROOT"),
      ),
    ).toEqual([
      {
        path: routeMapPath("DATABASE_ROOT"),
        element: "<DatabaseRoutes {...commonPageProps} />",
      },
    ]);
    // Loaded lazily, with its words in the reader's language (#12408).
    expect(dense(readSource("App.tsx"))).toContain(
      'lazy(()=>{returnwithLocaleArea("./Routes/DatabaseRoutes",()=>{returnimport("./Routes/DatabaseRoutes");});})',
    );
  });
});

describe("every navigable page has breadcrumbs", () => {
  const breadcrumbs: string = squash(
    readSource("Utils", "Breadcrumbs", "DatabaseBreadcrumbs.ts"),
  );

  test.each(NAVIGABLE_PAGE_KEYS)("%s has a breadcrumb trail", (key: string) => {
    expect(breadcrumbs).toContain(`PageMap.${key},`);
  });

  test.each([
    ["DATABASE_SERVERS", ["Project", "Databases"]],
    ["DATABASE_SERVER_VIEW", ["Project", "Databases", "View Database"]],
    [
      "DATABASE_SERVER_VIEW_ENDPOINTS",
      ["Project", "Databases", "View Database", "Endpoints"],
    ],
    [
      "DATABASE_SERVER_VIEW_AUDIT_LOGS",
      ["Project", "Databases", "View Database", "Audit Logs"],
    ],
    [
      "DATABASE_SERVER_VIEW_DELETE",
      ["Project", "Databases", "View Database", "Delete Database"],
    ],
    ["DATABASE_ARCHIVED", ["Project", "Databases", "Archived"]],
    [
      "DATABASE_SETTINGS_OWNER_RULE_VIEW",
      ["Project", "Databases", "Owner Rules", "View Rule"],
    ],
  ])("%s reads %j", (key: string, titles: Array<string>) => {
    const start: number = breadcrumbs.indexOf(`PageMap.${key},`);
    const entry: string = dense(
      breadcrumbs.slice(start, breadcrumbs.indexOf("]),", start)),
    );
    // The whole trail, in order, and nothing after its last title.
    expect(entry).toMatch(
      new RegExp(
        `\\[${dense(
          titles
            .map((title: string): string => {
              return `"${title}"`;
            })
            .join(","),
        )},?$`,
      ),
    );
  });

  test("the breadcrumb module is exported from the barrel", () => {
    expect(readSource("Utils", "Breadcrumbs", "index.ts")).toContain(
      'export * from "./DatabaseBreadcrumbs";',
    );
  });

  test("both layouts read the Databases trail", () => {
    expect(readSource("Pages", "Database", "Layout.tsx")).toContain(
      "getDatabaseBreadcrumbs(path)",
    );
    expect(readSource("Pages", "Database", "View", "Layout.tsx")).toContain(
      "getDatabaseBreadcrumbs(path)",
    );
  });
});

describe("the side menus reach the whole product", () => {
  test("the product side menu links to the list, archive, docs and rules", () => {
    const sideMenu: string = dense(
      readSource("Pages", "Database", "SideMenu.tsx"),
    );

    for (const key of [
      "DATABASE_SERVERS",
      "DATABASE_ARCHIVED",
      "DATABASE_DOCUMENTATION",
      "DATABASE_SETTINGS_OWNER_RULES",
      "DATABASE_SETTINGS_LABEL_RULES",
    ]) {
      expect(sideMenu).toContain(`RouteMap[PageMap.${key}]asRoute`);
    }
  });

  test("the database side menu links to every view page", () => {
    const sideMenu: string = dense(
      readSource("Pages", "Database", "View", "SideMenu.tsx"),
    );

    for (const [, key] of VIEW_PAGES) {
      expect(sideMenu).toContain(`RouteMap[PageMap.${key}]asRoute`);
    }
  });

  test("the database side menu links to every AI page in its AI section", () => {
    const sideMenu: string = dense(
      readSource("Pages", "Database", "View", "SideMenu.tsx"),
    );

    for (const [, key] of AI_PAGES) {
      expect(sideMenu).toContain(`RouteMap[PageMap.${key}]asRoute`);
    }
    expect(sideMenu).toContain('<SideMenuSectiontitle="AI">');
  });

  test("the database side menu links to its Security pages through Data Security's menu", () => {
    const sideMenu: string = dense(
      readSource("Pages", "Database", "View", "SideMenu.tsx"),
    );

    expect(sideMenu).toContain(
      "useResourceDataSecurityMenu({kind:DataStoreResourceKind.DatabaseServer,modelId:props.modelId,})",
    );
    expect(sideMenu).toContain(
      '{dataSecurityMenu?(<SideMenuSectiontitle="Security">',
    );
    expect(sideMenu).toContain("to:dataSecurityMenu.dataSecurityRoute,");
    expect(sideMenu).toContain("to:dataSecurityMenu.complianceRoute,");

    // The menu's two routes are this kind's pages, the ones routed above.
    expect(
      dense(
        readSource(
          "Components",
          "ResourceDataSecurity",
          "ResourceDataSecurityPages.ts",
        ),
      ),
    ).toContain(
      "[DataStoreResourceKind.DatabaseServer]:{dataSecurity:PageMap.DATABASE_SERVER_VIEW_DATA_SECURITY,compliance:PageMap.DATABASE_SERVER_VIEW_COMPLIANCE,}",
    );
  });

  test("the activity badges count by the databaseServers relation", () => {
    const sideMenu: string = squash(
      readSource("Pages", "Database", "View", "SideMenu.tsx"),
    );

    expect(
      sideMenu.match(/databaseServers: new Includes\(\[props\.modelId\]\)/g),
    ).toHaveLength(3);
    expect(sideMenu).not.toContain("podmanHosts");
  });
});

describe("the AI pages are routed like every other view page", () => {
  const routesRaw: string = readSource("Routes", "DatabaseRoutes.tsx");

  test.each(AI_PAGES)(
    "Pages/Database/View/AI/%s exists, is imported and mounted two segments deep for %s",
    (file: string, key: string, segment: string) => {
      expect(
        fs.existsSync(
          path.join(DASHBOARD_SRC, "Pages", "Database", "View", "AI", file),
        ),
      ).toBe(true);
      expect(routesRaw).toContain(
        `from "../Pages/Database/View/AI/${file.replace(/\.tsx$/, "")}"`,
      );
      expect(dense(routesRaw)).toMatch(
        new RegExp(`RouteUtil\\.getLastPathForKey\\(PageMap\\.${key},2,?\\)`),
      );
      expect(dense(readSource("Utils", "RouteMap.ts"))).toContain(
        `[PageMap.${key}]:\`\${RouteParams.ModelID}/${segment}\``,
      );
    },
  );

  test("the AI pages render the generic resource AI components for a database server", () => {
    for (const [file] of AI_PAGES) {
      const source: string = readSource(
        "Pages",
        "Database",
        "View",
        "AI",
        file,
      );
      expect(source).toContain("AiResourceType.DatabaseServer");
      expect(source).toContain("Components/ResourceAiAgent/");
    }
  });
});

describe("the navbar link exists in the Resources section", () => {
  const navBarRaw: string = readSource("Utils", "NavigationItems.tsx");
  const navBar: string = squash(navBarRaw);

  function entry(): string {
    const titleIndex: number = navBar.indexOf(
      't("navbar.items.databasesTitle"',
    );
    const start: number = navBar.lastIndexOf("{", titleIndex);
    return navBar.slice(start, navBar.indexOf("},", titleIndex) + 1);
  }

  test("there is a live, translated entry", () => {
    expect(dense(navBarRaw)).toContain('t("navbar.items.databasesTitle"');
    expect(dense(navBarRaw)).toContain('t("navbar.items.databasesDescription"');
    expect(squash(stripComments(navBarRaw))).toContain(
      't("navbar.items.databasesTitle"',
    );
  });

  test("it routes to the list and carries the Database icon", () => {
    expect(entry()).toContain("RouteMap[PageMap.DATABASE_SERVERS] as Route");
    expect(entry()).toContain(
      "activeRoute: RouteMap[PageMap.DATABASE_SERVERS]",
    );
    expect(entry()).toContain("icon: IconProp.Database");
  });

  test("it is a cross-platform catalog, not an Infrastructure product", () => {
    expect(entry()).toContain("category: resourcesCategory");
    expect(entry()).not.toContain("infrastructureCategory");
  });

  test('nothing in it contains "rum" or "k8s", which must each find one product', () => {
    expect(entry().toLowerCase()).not.toContain("rum");
    expect(entry().toLowerCase()).not.toContain("k8s");
  });

  test("it answers the searches people make for database engines", () => {
    for (const keyword of ["postgres", "mysql", "redis", "mongodb"]) {
      expect(entry()).toContain(`"${keyword}"`);
    }
  });
});

describe("the navbar entry is translated everywhere", () => {
  const LOCALES_DIR: string = path.join(DASHBOARD_SRC, "Locales");

  const localeFiles: Array<string> = fs
    .readdirSync(LOCALES_DIR)
    .filter((file: string): boolean => {
      return file.endsWith(".json");
    });

  test("all 18 locale files are present", () => {
    expect(localeFiles.length).toBe(18);
  });

  test.each(localeFiles)(
    "%s carries the Databases nav keys",
    (file: string) => {
      const contents: Record<string, any> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIR, file), "utf8"),
      );
      const items: Record<string, string> = contents["navbar"]?.["items"] || {};

      expect(typeof items["databasesTitle"]).toBe("string");
      expect(items["databasesTitle"]!.length).toBeGreaterThan(0);
      expect(typeof items["databasesDescription"]).toBe("string");
      expect(items["databasesDescription"]!.length).toBeGreaterThan(0);

      const text: string = `${items["databasesTitle"]} ${items["databasesDescription"]}`;
      expect(text.toLowerCase()).not.toContain("rum");
      expect(text.toLowerCase()).not.toContain("k8s");
    },
  );

  /*
   * The Dashboard's locale files keep their keys sorted (#13335): every
   * language in en.json's order, which sorts each object's keys. The two
   * Databases keys sit side by side, in their sorted place among the
   * products'.
   */
  test.each(localeFiles)(
    "%s keeps the Databases keys together, in their sorted place",
    (file: string) => {
      const contents: Record<string, any> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIR, file), "utf8"),
      );
      const keys: Array<string> = Object.keys(
        contents["navbar"]?.["items"] || {},
      );
      const databasesIndex: number = keys.indexOf("databasesDescription");

      expect(databasesIndex).toBeGreaterThan(-1);
      expect(keys[databasesIndex + 1]).toBe("databasesTitle");
      expect(keys).toEqual([...keys].sort());
    },
  );

  test("English says Databases and no other locale reuses the English description", () => {
    const english: Record<string, any> = JSON.parse(
      fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
    );
    expect(english["navbar"]["items"]["databasesTitle"]).toBe("Databases");

    for (const file of localeFiles) {
      if (file === "en.json") {
        continue;
      }
      const contents: Record<string, any> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIR, file), "utf8"),
      );
      expect(contents["navbar"]["items"]["databasesDescription"]).not.toBe(
        english["navbar"]["items"]["databasesDescription"],
      );
    }
  });

  test("the English fallback in the nav item matches en.json", () => {
    const english: Record<string, any> = JSON.parse(
      fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
    );
    const navBar: string = squash(readSource("Utils", "NavigationItems.tsx"));

    expect(navBar).toContain(
      `"navbar.items.databasesDescription", "${english["navbar"]["items"]["databasesDescription"]}"`,
    );
  });
});

describe("the chip other products render for the databaseServers relation", () => {
  test("DatabaseServerElement links to the database view", () => {
    const chip: string = squash(
      readSource("Components", "DatabaseServer", "DatabaseServerElement.tsx"),
    );

    expect(chip).toContain("RouteMap[PageMap.DATABASE_SERVER_VIEW] as Route");
    expect(chip).toContain("props.databaseServer._id");
    /*
     * The name reads its own way in a right-to-left page (RecordLinkName,
     * #6849), with the database's icon where the view asks for one: the
     * affected resources cell draws each kind's icon, and a table's cell
     * draws the name alone, as for every other kind.
     */
    expect(chip).toContain(
      "<RecordLinkName name={props.databaseServer.name} icon={props.showIcon ? IconProp.Database : undefined} />",
    );
    expect(
      squash(
        readSource(
          "Components",
          "AffectedResources",
          "AffectedResourcesCell.tsx",
        ),
      ),
    ).toContain(
      "<DatabaseServerElement databaseServer={item.model} showIcon={true}",
    );
    expect(chip).toContain("export default DatabaseServerElement");
  });

  test("DatabaseServersElement lists them with the chip", () => {
    const list: string = squash(
      readSource("Components", "DatabaseServer", "DatabaseServersElement.tsx"),
    );

    expect(list).toContain("<DatabaseServerElement");
    expect(list).toContain('noItemsMessage="No databases."');
  });
});

describe("the install guide embeds the real agent configuration", () => {
  test("the card renders the setup guide builders with the selected key", () => {
    const card: string = squash(
      readSource("Components", "DatabaseServer", "DocumentationCard.tsx"),
    );

    expect(card).toContain("const DatabaseDocumentationCard");
    expect(card).toContain("<SetupGuideCard");
    expect(card).toContain("getDatabaseAgentSetupGuide({");
    expect(card).toContain("getDatabaseOwnCollectorSetupGuide({");
    // The key SetupGuideCard's shared picker selected, and whether it is one.
    expect(card.match(/apiKey: context\.apiKey,/g)?.length).toBe(2);
    expect(card.match(/hasApiKey: context\.hasApiKey,/g)?.length).toBe(2);
    expect(card).toContain("RouteMap[PageMap.MONITOR_CREATE] as Route");
    expect(card).toContain("export default DatabaseDocumentationCard");
    // The key picker is the shared one now: no private copy of it here.
    expect(card).not.toContain("ModelFormModal");
    expect(card).not.toContain("TelemetryIngestionKey");
  });

  test("the builder takes the configs from the generated embed, not a paraphrase", () => {
    const builder: string = readSource(
      "Pages",
      "Database",
      "Utils",
      "DocumentationMarkdown.ts",
    );

    expect(builder).toContain('from "./DatabaseAgentConfigs"');
    expect(builder).toContain("DATABASE_AGENT_CONFIGS[data.engine]");
    expect(builder).toContain("DATABASE_AGENT_DOCKER_COMPOSE");
    expect(builder).toContain("ONEUPTIME_URL=${data.oneuptimeUrl}");
    expect(builder).toContain("ONEUPTIME_INGESTION_KEY=${data.apiKey}");
    expect(builder).not.toContain("<YOUR_API_KEY>");
  });
});

describe("no other product's concepts leaked into the Databases pages", () => {
  const databaseDir: string = path.join(DASHBOARD_SRC, "Pages", "Database");
  const TS_FILE_PATTERN: RegExp = /\.tsx?$/;

  function walk(directory: string): Array<string> {
    const out: Array<string> = [];
    for (const item of fs.readdirSync(directory, { withFileTypes: true })) {
      const absolute: string = path.join(directory, item.name);
      if (item.isDirectory()) {
        out.push(...walk(absolute));
      } else if (TS_FILE_PATTERN.test(item.name)) {
        out.push(absolute);
      }
    }
    return out;
  }

  const files: Array<string> = walk(databaseDir).filter((file: string) => {
    // The generated agent-config embed is YAML, not page code.
    return !file.endsWith("DatabaseAgentConfigs.ts");
  });

  test("there are Databases page sources to scan", () => {
    expect(files.length).toBeGreaterThan(25);
  });

  test.each(
    files.map((file: string): string => {
      return path.relative(databaseDir, file);
    }),
  )("%s carries no Podman / Cloud identifiers", (relative: string) => {
    const source: string = fs.readFileSync(
      path.join(databaseDir, relative),
      "utf8",
    );

    for (const forbidden of [
      "PodmanHost",
      "podmanHosts: new Includes",
      "PODMAN_",
      "CloudResource",
      "CLOUD_",
      "cloudPlatform",
    ]) {
      expect(source).not.toContain(forbidden);
    }
  });

  test("the pages use database- prefixed table and storage keys", () => {
    expect(readSource("Pages", "Database", "Databases.tsx")).toContain(
      'userPreferencesKey="database-servers-table"',
    );
    expect(readSource("Pages", "Database", "Archived.tsx")).toContain(
      'userPreferencesKey="database-archived-table"',
    );
    expect(readSource("Pages", "Database", "View", "Endpoints.tsx")).toContain(
      'userPreferencesKey="database-server-endpoints-table"',
    );
    expect(readSource("Pages", "Database", "View", "Overview.tsx")).toContain(
      '"database-overview-auto-refresh-interval"',
    );
    expect(readSource("Pages", "Database", "View", "Logs.tsx")).toContain(
      "`database-server-logs-${modelId.toString()}`",
    );
  });
});
