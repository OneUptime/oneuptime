// UX rule: Docs/ux/README.md#side-menus
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { act, cleanup, RenderResult, screen } from "@testing-library/react";
import fs from "fs";
import path from "path";
import * as React from "react";
import { FunctionComponent, ReactElement } from "react";
import ts from "typescript";
import Route from "../../Types/API/Route";
import { DataStoreResourceKind } from "../../Types/DataSecurity/DataStoreResource";
import Link from "../../Types/Link";
import MonitorType from "../../Types/Monitor/MonitorType";
import ObjectID from "../../Types/ObjectID";
import SliType from "../../Types/ServiceLevelObjective/SliType";
import SideMenuItem from "../../UI/Components/SideMenu/SideMenuItem";
import UserUtil from "../../UI/Utils/User";
import ProjectUtil from "../../UI/Utils/Project";
import Project from "../../Models/DatabaseModels/Project";
import AdminPageMap from "../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import AdminRouteMap from "../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import AdminSettingsSideMenu from "../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/SideMenu";
import AlertsSideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/Alerts/SideMenu";
import CloudSideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/Cloud/SideMenu";
import DataObservabilitySideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/SideMenu";
import DataSecuritySideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/DataSecurity/SideMenu";
import IncidentsSideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/Incidents/SideMenu";
import InventorySideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/Inventory/SideMenu";
import OnCallDutySideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/SideMenu";
import SloViewSideMenu from "../../../App/FeatureSet/Dashboard/src/Pages/Slo/View/SideMenu";
import DashPageMap from "../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import DashRouteMap, * as DashRouteModule from "../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import {
  getResourceComplianceRoute,
  getResourceDataSecurityRoute,
} from "../../../App/FeatureSet/Dashboard/src/Components/ResourceDataSecurity/ResourceDataSecurityPages";
import {
  DESKTOP_WIDTH,
  MOBILE_WIDTH,
  PROJECT_ID,
  activeLinkTitles,
  goTo,
  isExpanded,
  renderMenu,
  setViewportWidth,
} from "./Dashboard/SideMenuHarness";

/*
 * EVERY PAGE WITH A SIDE MENU HIGHLIGHTS WHERE THE PERSON IS (#13011).
 *
 * When a user arrives at a section from the navigation bar (e.g. Admin
 * Dashboard > Settings), lands on a bare product index address (On-Call Duty,
 * Data Security, Data Observability, Inventory, Topology), or opens a nested
 * detail page (Global SSO/OIDC provider, episode rule view, cloud cost group,
 * legacy SLO charts), the side menu must highlight the active item and open
 * its section so the reader is never dropped into a menu with nothing lit.
 *
 * This guard extracts every routed page under a SideMenu across AdminDashboard
 * and Dashboard, renders each actual SideMenu and walks it through its pages,
 * as a reader does, to assert that exactly one entry is highlighted on each.
 */

jest.mock("../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../UI/Config",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };

  Object.defineProperty(mocked, "BILLING_ENABLED", {
    get: (): boolean => {
      return true;
    },
  });

  return mocked;
});

jest.mock("react-i18next", () => {
  const nodeFs: typeof import("fs") = jest.requireActual(
    "fs",
  ) as typeof import("fs");
  const nodePath: typeof import("path") = jest.requireActual(
    "path",
  ) as typeof import("path");

  const adminEnglish: Record<string, unknown> = JSON.parse(
    nodeFs.readFileSync(
      nodePath.join(
        __dirname,
        "..",
        "..",
        "..",
        "App",
        "FeatureSet",
        "AdminDashboard",
        "src",
        "Locales",
        "en.json",
      ),
      "utf8",
    ),
  ) as Record<string, unknown>;

  const translate: (key: string) => string = (key: string): string => {
    let value: unknown = adminEnglish;

    for (const part of key.split(".")) {
      if (typeof value !== "object" || value === null) {
        return key;
      }

      value = (value as Record<string, unknown>)[part];
    }

    return typeof value === "string" ? value : key;
  };

  return {
    useTranslation: () => {
      return { t: translate };
    },
  };
});

jest.mock("../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      count: (): Promise<number> => {
        return Promise.resolve(0);
      },
      getList: (): Promise<unknown> => {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 10 });
      },
      getItem: (): Promise<null> => {
        return Promise.resolve(null);
      },
    },
  };
});

jest.mock("../../../App/FeatureSet/Dashboard/src/Utils/IncidentState", () => {
  return {
    __esModule: true,
    default: {
      getUnresolvedIncidentStates: (): Promise<Array<unknown>> => {
        return Promise.resolve([]);
      },
    },
  };
});

jest.mock("../../../App/FeatureSet/Dashboard/src/Utils/AlertState", () => {
  return {
    __esModule: true,
    default: {
      getUnresolvedAlertStates: (): Promise<Array<unknown>> => {
        return Promise.resolve([]);
      },
    },
  };
});

jest.mock(
  "../../../App/FeatureSet/Dashboard/src/Utils/ScheduledMaintenanceState",
  () => {
    return {
      __esModule: true,
      default: {
        getActiveScheduledMaintenanceStates: (): Promise<Array<unknown>> => {
          return Promise.resolve([]);
        },
      },
    };
  },
);

jest.mock(
  "../../../App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationsSideMenuItem",
  () => {
    return {
      __esModule: true,
      default: (props: { link: Link }): ReactElement => {
        return <SideMenuItem link={props.link} />;
      },
    };
  },
);

jest.mock(
  "../../../App/FeatureSet/Dashboard/src/Components/ResourceDataSecurity/UseResourceSecurityMenu",
  () => {
    return {
      __esModule: true,
      useResourceSecurityEventsMenu: (): boolean => {
        return true;
      },
      useResourceDataSecurityMenu: (data: {
        kind: DataStoreResourceKind;
        modelId: ObjectID;
      }): { dataSecurityRoute: Route; complianceRoute: Route } | null => {
        const dataSecurityRoute: Route | null = getResourceDataSecurityRoute(
          data.kind,
          data.modelId,
        );
        const complianceRoute: Route | null = getResourceComplianceRoute(
          data.kind,
          data.modelId,
        );

        if (!dataSecurityRoute || !complianceRoute) {
          return null;
        }

        return { dataSecurityRoute, complianceRoute };
      },
    };
  },
);

const REPO_ROOT: string = path.join(__dirname, "..", "..", "..", "..");
const MODEL_ID: ObjectID = new ObjectID("0193c0de-4444-4aaa-8bbb-000000000004");
const SUB_MODEL_ID: ObjectID = new ObjectID(
  "0193c0de-5555-4aaa-8bbb-000000000005",
);

const MENU_PROPS: Record<string, unknown> = {
  modelId: MODEL_ID,
  monitorType: MonitorType.Website,
  hasCustomFields: true,
  hasRecommendations: true,
  hasStreamedLogs: true,
  hasSecurityEvents: true,
  sliType: SliType.MonitorUptime,
  project: {
    _id: PROJECT_ID,
    isFeatureFlagMonitorGroupsEnabled: true,
  },
};

/*
 * Routes whose side menu entry is legitimately omitted in this unit render
 * (because the page hides the side menu entirely or gates its menu entry on a
 * runtime OS/license fetch). Keep this list minimal: every other routed page
 * under a SideMenu must light an entry.
 */
const ALLOWED_UNLIT_ROUTES: Readonly<Record<string, string>> = {
  "/dashboard/:projectId/incidents/episodes/create":
    "IncidentsRoutes sets hideSideMenu=true on the create episode page.",
  "/dashboard/:projectId/alerts/episodes/create":
    "AlertRoutes sets hideSideMenu=true on the create episode page.",
  "/dashboard/:projectId/host/:id/services":
    "Host/View/SideMenu shows Services only after fetching Windows osType.",
  "/dashboard/:projectId/host/:id/services/:subModelId":
    "Host/View/SideMenu shows Services only after fetching Windows osType.",
  "/dashboard/:projectId/host/:id/systemd":
    "Host/View/SideMenu shows Systemd Units only after fetching Linux osType.",
  "/dashboard/:projectId/host/:id/systemd/:subModelId":
    "Host/View/SideMenu shows Systemd Units only after fetching Linux osType.",
  "/dashboard/:projectId/teams/:id/compliance":
    "Teams/View/SideMenu shows Compliance only when Enterprise/Scale plan is eligible.",
};

function populateConcretePath(rawPath: string): string {
  return (
    rawPath
      .replace(/:projectId/gi, PROJECT_ID)
      .replace(/:id/gi, MODEL_ID.toString())
      .replace(/:subModelId/gi, SUB_MODEL_ID.toString())
      .replace(/:([a-zA-Z0-9_]+)/g, "0193c0de-6666-4aaa-8bbb-000000000006")
      .replace(/\/\*$/, "")
      .replace(/\/+/g, "/")
      .replace(/\/$/, "") || "/"
  );
}

function normalizeTemplate(rawPath: string): string {
  return (
    rawPath.replace(/\/\*$/, "").replace(/\/+/g, "/").replace(/\/$/, "") || "/"
  );
}

function joinPaths(base: string, rel: string): string {
  if (!rel || rel === "/") {
    return base || "/";
  }

  if (rel.startsWith("/")) {
    return rel;
  }

  const cleanBase: string = base.replace(/\/\*$/, "").replace(/\/$/, "");
  return `${cleanBase}/${rel}`;
}

function resolveImportPath(fromFile: string, spec: string): string | null {
  if (!spec.startsWith(".")) {
    return null;
  }

  const base: string = path.normalize(path.join(path.dirname(fromFile), spec));

  for (const suffix of [".tsx", ".ts", "/Index.tsx", "/index.tsx", ""]) {
    if (fs.existsSync(base + suffix) && fs.statSync(base + suffix).isFile()) {
      return base + suffix;
    }
  }

  return null;
}

function parseImports(filePath: string): Record<string, string> {
  const src: string = fs.readFileSync(filePath, "utf8");
  const imports: Record<string, string> = {};

  for (const match of src.matchAll(
    /import\s+([A-Za-z0-9_]+)\s+from\s+["']([^"']+)["']/g,
  )) {
    const resolved: string | null = resolveImportPath(filePath, match[2]!);
    if (resolved) {
      imports[match[1]!] = resolved;
    }
  }

  for (const match of src.matchAll(
    /const\s+([A-Za-z0-9_]+)[\s\S]{0,250}?import\(\s*["']([^"']+)["']\s*\)/g,
  )) {
    const resolved: string | null = resolveImportPath(filePath, match[2]!);
    if (resolved) {
      imports[match[1]!] = resolved;
    }
  }

  return imports;
}

function isSideMenuModule(filePath: string): boolean {
  if (!fs.existsSync(filePath)) {
    return false;
  }

  const src: string = fs.readFileSync(filePath, "utf8");
  return (
    src.includes('from "Common/UI/Components/SideMenu/SideMenu"') ||
    src.includes("from 'Common/UI/Components/SideMenu/SideMenu'")
  );
}

function findSideMenuRenderedByFile(
  filePath: string,
  visited: Set<string> = new Set(),
): string | null {
  if (visited.has(filePath) || !fs.existsSync(filePath)) {
    return null;
  }

  visited.add(filePath);
  const src: string = fs.readFileSync(filePath, "utf8");
  const imports: Record<string, string> = parseImports(filePath);

  for (const [compName, target] of Object.entries(imports)) {
    if (isSideMenuModule(target) && new RegExp(`<${compName}\\b`).test(src)) {
      return target;
    }
  }

  const wrapped: RegExpMatchArray | null = src.match(
    /return\s*\(\s*<([A-Za-z0-9_]+)/,
  );
  const wrappedFile: string | undefined = wrapped
    ? imports[wrapped[1]!]
    : undefined;
  if (wrappedFile) {
    return findSideMenuRenderedByFile(wrappedFile, visited);
  }

  return null;
}

interface RoutedPage {
  sourceFile: string;
  fullPathTemplate: string;
  concretePath: string;
  elemTag: string;
  sideMenuFile: string;
}

function evalDashboardPathExpr(exprText: string): string | null {
  const trimmed: string = exprText
    .trim()
    .replace(/^\{|\}$/g, "")
    .trim();

  if (trimmed === '""' || trimmed === "''") {
    return "";
  }

  if (trimmed.startsWith('"') || trimmed.startsWith("'")) {
    return trimmed.slice(1, -1);
  }

  const rmMatch: RegExpMatchArray | null = trimmed.match(
    /RouteMap\[\s*PageMap\.([A-Z0-9_]+)\s*\]/,
  );
  if (rmMatch) {
    const key: string = (DashPageMap as Record<string, string>)[rmMatch[1]!]!;
    const route: Route | undefined = DashRouteMap[key];
    return route ? route.toString() : null;
  }

  const rpMatch: RegExpMatchArray | null = trimmed.match(
    /([A-Za-z0-9_]+RoutePath)\[\s*PageMap\.([A-Z0-9_]+)\s*\]/,
  );
  if (rpMatch) {
    const dict: Record<string, string> | undefined = (
      DashRouteModule as unknown as Record<
        string,
        Record<string, string> | undefined
      >
    )[rpMatch[1]!];
    const key: string = (DashPageMap as Record<string, string>)[rpMatch[2]!]!;
    if (dict && key in dict) {
      return dict[key] || "";
    }
    return "";
  }

  const lastMatch: RegExpMatchArray | null = trimmed.match(
    /RouteUtil\.getLastPathForKey\(\s*PageMap\.([A-Z0-9_]+)(?:\s*,\s*(\d+))?\s*,?\s*\)/,
  );
  if (lastMatch) {
    const key: string = (DashPageMap as Record<string, string>)[lastMatch[1]!]!;
    const count: number | undefined = lastMatch[2]
      ? Number(lastMatch[2])
      : undefined;
    return DashRouteModule.RouteUtil.getLastPathForKey(
      key as DashPageMap,
      count,
    );
  }

  return null;
}

const REDIRECT_OR_NON_MENU_ELEMENTS: ReadonlySet<string> = new Set([
  "Navigate",
  "MovedPageRedirect",
  "MovedRunnerPageRedirect",
  "MovedNumberPrefixPageRedirect",
  "PageNotFound",
  "UserSettingsLanding",
  "InventoryItemTelemetryRedirect",
  "UsersViewNotificationRules",
  "StatusPagesViewGroups",
  "RemountOnAddressChange",
]);

function extractRoutesFromFile(
  filePath: string,
  mountPrefix: string,
  initialSideMenu: string | null,
  isAdmin: boolean,
  fileSideMenuCache: Map<string, string | null>,
): Array<RoutedPage> {
  const src: string = fs.readFileSync(filePath, "utf8");
  const sf: ts.SourceFile = ts.createSourceFile(
    filePath,
    src,
    ts.ScriptTarget.Latest,
    true,
  );
  const imports: Record<string, string> = parseImports(filePath);
  const routes: Array<RoutedPage> = [];

  const getSideMenu: (f: string | null) => string | null = (
    f: string | null,
  ): string | null => {
    if (!f) {
      return null;
    }

    if (!fileSideMenuCache.has(f)) {
      fileSideMenuCache.set(f, findSideMenuRenderedByFile(f));
    }

    return fileSideMenuCache.get(f) || null;
  };

  function getAttr(
    open: ts.JsxOpeningLikeElement,
    name: string,
  ): ts.JsxAttribute | null {
    for (const prop of open.attributes.properties) {
      if (
        ts.isJsxAttribute(prop) &&
        ts.isIdentifier(prop.name) &&
        prop.name.text === name
      ) {
        return prop;
      }
    }

    return null;
  }

  function getTag(expr: ts.Expression): string | null {
    if (ts.isJsxSelfClosingElement(expr)) {
      return expr.tagName.getText(sf);
    }

    if (ts.isJsxElement(expr)) {
      return expr.openingElement.tagName.getText(sf);
    }

    if (ts.isParenthesizedExpression(expr)) {
      return getTag(expr.expression);
    }

    if (ts.isConditionalExpression(expr)) {
      return getTag(expr.whenTrue) || getTag(expr.whenFalse);
    }

    return null;
  }

  function findMountedChildRoutesTag(node: ts.Node): string | null {
    let found: string | null = null;

    function scan(current: ts.Node): void {
      if (found) {
        return;
      }

      if (ts.isJsxSelfClosingElement(current)) {
        const tag: string = current.tagName.getText(sf);
        if (tag.endsWith("Routes")) {
          found = tag;
        }
      }

      if (ts.isJsxElement(current)) {
        const tag: string = current.openingElement.tagName.getText(sf);
        if (tag.endsWith("Routes")) {
          found = tag;
        }
      }

      ts.forEachChild(current, scan);
    }

    scan(node);
    return found;
  }

  function visit(
    node: ts.Node,
    curPrefix: string,
    curSideMenu: string | null,
  ): void {
    const element: ts.JsxOpeningLikeElement | null = ts.isJsxElement(node)
      ? node.openingElement
      : ts.isJsxSelfClosingElement(node)
        ? node
        : null;

    if (element && element.tagName.getText(sf) === "PageRoute") {
      const open: ts.JsxOpeningLikeElement = element;
      const pathAttr: ts.JsxAttribute | null = getAttr(open, "path");
      const indexAttr: ts.JsxAttribute | null = getAttr(open, "index");
      const elemAttr: ts.JsxAttribute | null = getAttr(open, "element");

      let segPath: string | null = "";

      if (indexAttr) {
        segPath = "";
      } else if (pathAttr && pathAttr.initializer) {
        const raw: string = pathAttr.initializer.getText(sf);

        if (isAdmin) {
          const pm: RegExpMatchArray | null = raw.match(
            /PageMap\s*\.\s*([A-Z0-9_]+)/,
          );
          if (pm) {
            const key: string = (AdminPageMap as Record<string, string>)[
              pm[1]!
            ]!;
            segPath = AdminRouteMap[key]?.toString() || null;
          } else {
            segPath = raw.replace(/^["'{]|["'}]$/g, "");
          }
        } else {
          segPath = evalDashboardPathExpr(raw);
        }
      }

      if (segPath === null) {
        return;
      }

      const fullPathTemplate: string = joinPaths(curPrefix, segPath);

      let elemTag: string | null = null;
      let elemFile: string | null = null;

      if (
        elemAttr &&
        elemAttr.initializer &&
        ts.isJsxExpression(elemAttr.initializer) &&
        elemAttr.initializer.expression
      ) {
        elemTag = getTag(elemAttr.initializer.expression);
        elemFile = elemTag ? imports[elemTag] || null : null;

        if (!isAdmin && filePath.endsWith("App.tsx")) {
          const childRoutesTag: string | null = findMountedChildRoutesTag(
            elemAttr.initializer.expression,
          );
          if (childRoutesTag && imports[childRoutesTag]) {
            const layoutSideMenu: string | null =
              getSideMenu(elemFile) || curSideMenu;
            routes.push(
              ...extractRoutesFromFile(
                imports[childRoutesTag]!,
                fullPathTemplate,
                layoutSideMenu,
                false,
                fileSideMenuCache,
              ),
            );
            return;
          }
        }
      }

      const elemSideMenu: string | null = getSideMenu(elemFile);
      const effectiveSideMenu: string | null = elemSideMenu || curSideMenu;

      if (ts.isJsxElement(node) && node.children.length > 0) {
        for (const child of node.children) {
          visit(child, fullPathTemplate, effectiveSideMenu);
        }
        return;
      }

      if (
        effectiveSideMenu &&
        elemTag &&
        !REDIRECT_OR_NON_MENU_ELEMENTS.has(elemTag)
      ) {
        if (
          elemAttr &&
          elemAttr.initializer &&
          elemAttr.initializer.getText(sf).includes("<Navigate")
        ) {
          return;
        }

        routes.push({
          sourceFile: path.relative(REPO_ROOT, filePath),
          fullPathTemplate,
          concretePath: populateConcretePath(fullPathTemplate),
          elemTag,
          sideMenuFile: effectiveSideMenu,
        });
      }

      return;
    }

    ts.forEachChild(node, (child: ts.Node) => {
      visit(child, curPrefix, curSideMenu);
    });
  }

  visit(sf, mountPrefix, initialSideMenu);
  return routes;
}

const APPS: string = path.join(REPO_ROOT, "packages/App/FeatureSet");
const SIDE_MENU_CACHE: Map<string, string | null> = new Map();

const ROUTED_PAGES: Array<RoutedPage> = [
  ...extractRoutesFromFile(
    path.join(APPS, "AdminDashboard/src/App.tsx"),
    "",
    null,
    true,
    SIDE_MENU_CACHE,
  ),
  ...extractRoutesFromFile(
    path.join(APPS, "Dashboard/src/App.tsx"),
    "",
    null,
    false,
    SIDE_MENU_CACHE,
  ),
];

// Each menu, by the path of its file under FeatureSet, with the pages it is on.
const MENUS_WITH_PAGES: Array<[string, string, Array<RoutedPage>]> = Array.from(
  new Set(
    ROUTED_PAGES.map((page: RoutedPage): string => {
      return page.sideMenuFile;
    }),
  ),
)
  .sort()
  .map((file: string): [string, string, Array<RoutedPage>] => {
    return [
      path.relative(APPS, file),
      file,
      ROUTED_PAGES.filter((page: RoutedPage): boolean => {
        return (
          page.sideMenuFile === file &&
          !ALLOWED_UNLIT_ROUTES[normalizeTemplate(page.fullPathTemplate)]
        );
      }),
    ];
  });

describe("every page with a side menu highlights where the person is", () => {
  beforeEach(() => {
    setViewportWidth(DESKTOP_WIDTH);
    jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);
    /*
     * A menu that reads the current project itself (a status page's, for its
     * Monitor Group Rules entry) sees the same project MENU_PROPS hands the
     * others: monitor groups on, so every entry it can show is there.
     */
    jest
      .spyOn(ProjectUtil, "getCurrentProject")
      .mockReturnValue(
        Object.assign(
          new Project(),
          MENU_PROPS["project"] as Record<string, unknown>,
        ),
      );
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("the guard reads the routed pages of both apps", () => {
    expect(ROUTED_PAGES.length).toBeGreaterThan(1000);
    expect(MENUS_WITH_PAGES.length).toBeGreaterThan(80);
  });

  /*
   * The menu is mounted once and stays, as it does in the app while the
   * reader goes from page to page of a section. Mounted anew for each of
   * more than a thousand pages, the menus took most of a test's time limit
   * on a busy machine (#22185).
   */
  test.each(MENUS_WITH_PAGES)(
    "%s lights exactly one entry on each of its pages",
    async (_menu: string, sideMenuFile: string, pages: Array<RoutedPage>) => {
      const MenuComponent: FunctionComponent<Record<string, unknown>> = (
        jest.requireActual(sideMenuFile) as {
          default: FunctionComponent<Record<string, unknown>>;
        }
      ).default;
      let menu: RenderResult | undefined;
      const notLitOnce: Array<string> = [];

      for (const page of pages) {
        goTo(page.concretePath);

        if (menu) {
          const { rerender }: RenderResult = menu;

          await act(async () => {
            rerender(<MenuComponent {...MENU_PROPS} />);
          });
        } else {
          menu = await renderMenu(<MenuComponent {...MENU_PROPS} />);
        }

        const lit: Array<string> = activeLinkTitles();

        if (lit.length !== 1) {
          notLitOnce.push(
            `${page.sourceFile}: ${normalizeTemplate(page.fullPathTemplate)} (<${page.elemTag} />) lights ${lit.length === 0 ? "nothing" : `[${lit.join(", ")}]`}`,
          );
        }
      }

      expect(notLitOnce).toEqual([]);
    },
  );

  test.each([
    [
      "Admin Dashboard Settings landing (/admin/settings/authentication)",
      AdminRouteMap[AdminPageMap.SETTINGS]!.toString(),
      <AdminSettingsSideMenu />,
      "Basic",
      "Authentication",
    ],
    [
      "Admin Dashboard Settings bare path (/admin/settings)",
      "/admin/settings",
      <AdminSettingsSideMenu />,
      "Basic",
      "Authentication",
    ],
    [
      "Admin Dashboard Settings legacy host path (/admin/settings/host)",
      "/admin/settings/host",
      <AdminSettingsSideMenu />,
      "Basic",
      "Authentication",
    ],
    [
      "Admin Dashboard Global SSO view",
      `/admin/settings/global-sso/${MODEL_ID.toString()}`,
      <AdminSettingsSideMenu />,
      "Basic",
      "Single Sign-On",
    ],
    [
      "Admin Dashboard Global OIDC view",
      `/admin/settings/global-oidc/${MODEL_ID.toString()}`,
      <AdminSettingsSideMenu />,
      "Basic",
      "Single Sign-On",
    ],
    [
      "On-Call Duty bare index route",
      `/dashboard/${PROJECT_ID}/on-call-duty`,
      <OnCallDutySideMenu />,
      "Policies",
      "On-Call Policies",
    ],
    [
      "On-Call Duty schedule owner rule view",
      `/dashboard/${PROJECT_ID}/on-call-duty/settings/owner-rules/schedules/${MODEL_ID.toString()}`,
      <OnCallDutySideMenu />,
      "Settings",
      "Owner Rules",
    ],
    [
      "On-Call Duty incoming call policy label rule view",
      `/dashboard/${PROJECT_ID}/on-call-duty/settings/label-rules/incoming-call-policies/${MODEL_ID.toString()}`,
      <OnCallDutySideMenu />,
      "Settings",
      "Label Rules",
    ],
    [
      "Data Security bare index route",
      `/dashboard/${PROJECT_ID}/data-security`,
      <DataSecuritySideMenu />,
      "Data Security",
      "Overview",
    ],
    [
      "Data Observability bare index route",
      `/dashboard/${PROJECT_ID}/data-observability`,
      <DataObservabilitySideMenu />,
      "Data Observability",
      "Overview",
    ],
    [
      "Data Observability pipeline owner rule view",
      `/dashboard/${PROJECT_ID}/data-observability/settings/owner-rules/pipelines/${MODEL_ID.toString()}`,
      <DataObservabilitySideMenu />,
      "Rules",
      "Owner Rules",
    ],
    [
      "Inventory bare index route",
      `/dashboard/${PROJECT_ID}/inventory`,
      <InventorySideMenu />,
      "Inventory",
      "Overview",
    ],
    [
      "Topology bare index route",
      `/dashboard/${PROJECT_ID}/topology`,
      <InventorySideMenu />,
      "Inventory",
      "Topology",
    ],
    [
      "Incidents episode owner rule view",
      `/dashboard/${PROJECT_ID}/incidents/settings/owner-rules/episodes/${MODEL_ID.toString()}`,
      <IncidentsSideMenu />,
      "Rules",
      "Owner Rules",
    ],
    [
      "Incidents episode privacy rule view",
      `/dashboard/${PROJECT_ID}/incidents/settings/privacy-rules/episodes/${MODEL_ID.toString()}`,
      <IncidentsSideMenu />,
      "Rules",
      "Privacy Rules",
    ],
    [
      "Incidents episode label rule view",
      `/dashboard/${PROJECT_ID}/incidents/settings/label-rules/episodes/${MODEL_ID.toString()}`,
      <IncidentsSideMenu />,
      "Rules",
      "Label Rules",
    ],
    [
      "Alerts episode owner rule view",
      `/dashboard/${PROJECT_ID}/alerts/settings/owner-rules/episodes/${MODEL_ID.toString()}`,
      <AlertsSideMenu />,
      "Rules",
      "Owner Rules",
    ],
    [
      "Alerts episode privacy rule view",
      `/dashboard/${PROJECT_ID}/alerts/settings/privacy-rules/episodes/${MODEL_ID.toString()}`,
      <AlertsSideMenu />,
      "Rules",
      "Privacy Rules",
    ],
    [
      "Alerts episode label rule view",
      `/dashboard/${PROJECT_ID}/alerts/settings/label-rules/episodes/${MODEL_ID.toString()}`,
      <AlertsSideMenu />,
      "Rules",
      "Label Rules",
    ],
    [
      "Cloud nested cost group view",
      `/dashboard/${PROJECT_ID}/cloud/cost-groups/${MODEL_ID.toString()}/groups/${SUB_MODEL_ID.toString()}`,
      <CloudSideMenu />,
      "Spend",
      "Cost Groups",
    ],
    [
      "SLO legacy charts route",
      `/dashboard/${PROJECT_ID}/slos/${MODEL_ID.toString()}/charts`,
      <SloViewSideMenu modelId={MODEL_ID} />,
      "Overview",
      "Metrics",
    ],
  ])(
    "%s lights its entry, expands its section, and names the mobile toggle",
    async (
      _label: string,
      pathname: string,
      menuElement: ReactElement,
      expectedSection: string,
      expectedTitle: string,
    ) => {
      goTo(pathname);
      await renderMenu(menuElement);

      expect(activeLinkTitles()).toEqual([expectedTitle]);
      expect(isExpanded(expectedSection)).toBe(true);
      cleanup();

      setViewportWidth(MOBILE_WIDTH);
      goTo(pathname);
      await renderMenu(menuElement);

      const mobileToggle: HTMLElement = screen.getByTestId(
        "mobile-sidemenu-toggle",
      );
      expect(mobileToggle).toHaveTextContent(expectedTitle);
      expect(mobileToggle).not.toHaveTextContent("Navigation");
    },
  );
});
