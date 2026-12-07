import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import fs from "fs";
import path from "path";
import React from "react";
import * as Router from "react-router-dom";
import type PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Route from "../../../Types/API/Route";

/*
 * Opening a project's monitors loads the list, not every monitor page
 * (#12616). The monitors' routes bring a monitor's frame (its header and
 * side menu) with them; every page - a monitor's tabs, create, guided
 * setup, the settings, the workspace connections - downloads when it is
 * first opened. So does a Developer page, in every section that draws
 * them, Import Alerts on the list, and the Security card on a monitor's
 * overview.
 *
 * The list is not among the routes' pages: App.tsx loads it at the
 * section's own URL, as an area of its own, so a new monitor's page or a
 * monitor's tab opened from a link no longer loads the list's code first
 * (#12722). DashboardLazyPages draws it in the real App.
 *
 * The real routes run here, with each page replaced by a recorder at its
 * module: a page's module runs when its code is fetched, and not before, so
 * what runs is what a browser would have downloaded.
 */

const dashboardSource: string = "../../../../App/FeatureSet/Dashboard/src";
const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
);

// A source with its whitespace runs as one space: prettier may wrap anywhere.
function dense(relativePath: string): string {
  return fs
    .readFileSync(path.join(DASHBOARD_SRC, relativePath), "utf8")
    .replace(/\s+/g, " ");
}

const ROUTES: string = dense("Routes/MonitorsRoutes.tsx");

// What the routes import from Pages/, by module.
const IMPORTED_PAGES: Array<string> = Array.from(
  ROUTES.matchAll(/import \w+ from "\.\.\/Pages\/([^"]+)";/g),
).map((match: RegExpMatchArray): string => {
  return match[1]!;
});

// The pages the routes load when first opened, by module, typed as it.
const LAZY_PAGES: Array<string> = Array.from(
  ROUTES.matchAll(
    /const \w+: React\.LazyExoticComponent< typeof import\("\.\.\/Pages\/([^"]+)"\)\.default > = lazy\(\(\) => \{ return import\("\.\.\/Pages\/\1"\); \}\);/g,
  ),
).map((match: RegExpMatchArray): string => {
  return match[1]!;
});

const DEVELOPER_PAGE: string = "Components/DeveloperDocs/DeveloperDocsPage";

// Every module a browser fetches only when a page asks for it.
const FETCHED_WHEN_OPENED: Set<string> = new Set([
  ...LAZY_PAGES.map((page: string): string => {
    return `Pages/${page}`;
  }),
  DEVELOPER_PAGE,
]);

const PROJECT_ID: string = "8f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b";
const MONITOR_ID: string = "6e1d2c3b-4a5f-4e6d-8c7b-9a0f1e2d3c4b";
const BASE: string = `/dashboard/${PROJECT_ID}/monitors`;

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route(`/dashboard/${PROJECT_ID}/home`),
  currentProject: null,
  hasPaymentMethod: true,
} as unknown as PageComponentProps;

// Each recorded module, in the order it ran.
const ran: Array<string> = [];

const frameLifecycle: { mounts: number; unmounts: number } = {
  mounts: 0,
  unmounts: 0,
};

// How often the section's own boundary, above the routes, had to show.
let sectionFallbacks: number = 0;

type RecordedPageProps = {
  pageRoute?: { toString: () => string } | undefined;
};

function mockPage(module: string): void {
  jest.doMock(`${dashboardSource}/${module}`, () => {
    ran.push(module);

    return {
      __esModule: true,
      default: (props: RecordedPageProps): React.ReactElement => {
        return (
          <div
            data-testid="page"
            data-page={module}
            data-page-route={props.pageRoute?.toString() || ""}
          />
        );
      },
    };
  });
}

/*
 * A monitor's frame, as Pages/Monitor/View/Layout.tsx draws it: the page
 * below waits for its code inside it (MonitorViewLayout.test.tsx draws the
 * real one doing so).
 */
function mockMonitorFrame(): void {
  jest.doMock(`${dashboardSource}/Pages/Monitor/View/Layout`, () => {
    ran.push("Pages/Monitor/View/Layout");

    return {
      __esModule: true,
      default: (): React.ReactElement => {
        React.useEffect(() => {
          frameLifecycle.mounts++;

          return () => {
            frameLifecycle.unmounts++;
          };
        }, []);

        return (
          <div data-testid="monitor-frame">
            <React.Suspense fallback={<div data-testid="page-downloading" />}>
              <Router.Outlet />
            </React.Suspense>
          </div>
        );
      },
    };
  });
}

const SectionFallback: React.FunctionComponent = (): React.ReactElement => {
  sectionFallbacks++;

  return <div data-testid="section-downloading" />;
};

// Opens another page from inside the router, as a link in the side menu does.
const OpenPage: React.FunctionComponent<{ to: string }> = (props: {
  to: string;
}): React.ReactElement => {
  const navigate: Router.NavigateFunction = Router.useNavigate();

  return (
    <button
      type="button"
      onClick={() => {
        navigate(props.to);
      }}
    >
      Open page
    </button>
  );
};

function renderAt(url: string, openNext?: string): void {
  // RouteUtil reads the project id from the address.
  window.history.pushState({}, "", url);

  const MonitorsRoutes: React.FunctionComponent<PageComponentProps> = (
    jest.requireActual(`${dashboardSource}/Routes/MonitorsRoutes`) as {
      default: React.FunctionComponent<PageComponentProps>;
    }
  ).default;

  render(
    <Router.MemoryRouter initialEntries={[url]} useTransitions={false}>
      {openNext ? <OpenPage to={openNext} /> : <></>}
      <Router.Routes>
        <Router.Route
          path={(RouteMap[PageMap.MONITORS_ROOT] as Route).toString()}
          element={
            // The boundary the monitors' section layout keeps above them.
            <React.Suspense fallback={<SectionFallback />}>
              <MonitorsRoutes {...PAGE_PROPS} />
            </React.Suspense>
          }
        />
      </Router.Routes>
    </Router.MemoryRouter>,
  );
}

// The modules fetched only when a page asked for them, in order.
function fetchedWhenOpened(): Array<string> {
  return ran.filter((module: string): boolean => {
    return FETCHED_WHEN_OPENED.has(module);
  });
}

async function pageDrawn(module: string): Promise<HTMLElement> {
  let page: HTMLElement | null = null;

  await waitFor(() => {
    page = screen.getByTestId("page");
    expect(page).toHaveAttribute("data-page", module);
  });

  return page!;
}

beforeEach(() => {
  // A cold module cache, as a browser that has fetched nothing yet.
  jest.resetModules();
  ran.length = 0;
  frameLifecycle.mounts = 0;
  frameLifecycle.unmounts = 0;
  sectionFallbacks = 0;

  // The renderer, the router and the routes on one React.
  jest.doMock("react", () => {
    return React;
  });
  jest.doMock("react-router-dom", () => {
    return Router;
  });
  jest.doMock("../../../UI/Components/Page/PageSkeleton", () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="page-downloading" />;
      },
    };
  });

  mockMonitorFrame();
  mockPage("Pages/Monitor/Monitors");
  mockPage("Components/Workspace/WorkspaceConnectionsOverview");
  mockPage(DEVELOPER_PAGE);

  for (const page of LAZY_PAGES) {
    mockPage(`Pages/${page}`);
  }
});

afterEach(() => {
  cleanup();
});

describe("what the monitors' routes bring with them", () => {
  test("a monitor's frame, and no page: not the list either (#12722)", () => {
    expect([...IMPORTED_PAGES].sort()).toEqual([
      "Monitor/View/Layout",
      // A type, which the build leaves out.
      "PageComponentProps",
    ]);
    expect(ROUTES).not.toContain("Pages/Monitor/Monitors");
  });

  test("App.tsx loads the list at the section's own URL, as an area of its own, inside the monitors' layout and ahead of the routes (#12722)", () => {
    const app: string = dense("App.tsx");

    expect(app).toContain(
      'const MonitorsList: LazyRoutes = lazy(() => { return withLocaleArea("./Pages/Monitor/Monitors", () => { return import("./Pages/Monitor/Monitors"); }); });',
    );
    // Its import is the list's only one, as an area must be.
    expect(app.split('import("./Pages/Monitor/Monitors")').length).toBe(2);

    const layout: number = app.indexOf(
      "<PageRoute element={<MonitorLayout {...commonPageProps} />}>",
    );
    const list: number = app.indexOf(
      'path={RouteMap[PageMap.MONITORS]?.toString() || ""}',
    );
    const routes: number = app.indexOf(
      'path={RouteMap[PageMap.MONITORS_ROOT]?.toString() || ""}',
    );

    expect(layout).toBeGreaterThan(0);
    expect(list).toBeGreaterThan(layout);
    expect(routes).toBeGreaterThan(list);
    expect(app.slice(list, routes)).toContain(
      "<MonitorsListPage {...commonPageProps} pageRoute={RouteMap[PageMap.MONITORS] as Route} />",
    );
    // Once it has settled, it fetches the routes, with their words.
    expect(app).toContain(
      "return whenShellSettled(() => { loadMonitorsRoutes().catch(",
    );
    expect(app).toContain(
      "const MonitorsRoutes: LazyRoutes = lazy(loadMonitorsRoutes);",
    );
  });

  test("every other page loads when it is first opened, typed as the module it loads", () => {
    // A monitor's tabs, create, guided setup, settings, workspace connections.
    expect(LAZY_PAGES.length).toBeGreaterThanOrEqual(38);
    expect(new Set(LAZY_PAGES).size).toBe(LAZY_PAGES.length);
    // Each lazy load in the file is one of them, written as above.
    expect(ROUTES.split("lazy(() =>").length - 1).toBe(LAZY_PAGES.length);

    for (const page of LAZY_PAGES) {
      expect({
        page,
        exists: fs.existsSync(path.join(DASHBOARD_SRC, "Pages", `${page}.tsx`)),
      }).toEqual({ page, exists: true });
    }
  });

  test("the list loads Import Alerts, and its rule parsers, only when it is opened", () => {
    const list: string = dense("Pages/Monitor/Monitors.tsx");
    const modal: string =
      '"../../Components/ObservabilityImport/ImportAlertsModal"';

    expect(list).not.toContain(`import ImportAlertsModal from ${modal};`);
    expect(list).toContain(
      `const ImportAlertsModal: React.LazyExoticComponent< typeof import(${modal}).default > = lazy(() => { return import(${modal}); });`,
    );
    // Drawn once, when opened, with nothing in its place while it downloads.
    expect(list.split("<ImportAlertsModal").length).toBe(2);
    expect(list).toContain(
      "{showImportModal ? ( <Suspense fallback={<></>}> <ImportAlertsModal",
    );
  });

  test("a Developer page loads when one is opened, in every section, under a boundary of its own", () => {
    const developerRoutes: string = dense(
      "Components/DeveloperDocs/DeveloperDocsRoutes.tsx",
    );

    expect(developerRoutes).not.toContain(
      'import DeveloperDocsPage from "./DeveloperDocsPage";',
    );
    expect(developerRoutes).toContain(
      'const DeveloperDocsPage: React.LazyExoticComponent< typeof import("./DeveloperDocsPage").default > = lazy(() => { return import("./DeveloperDocsPage"); });',
    );
    expect(developerRoutes.split("<DeveloperDocsPage").length).toBe(2);
    expect(developerRoutes).toContain(
      "<Suspense fallback={<PageSkeleton />}> <DeveloperDocsPage {...data.props}",
    );
  });

  test("a page waits for its code under a monitor's header and side menu, or the section's", () => {
    expect(dense("Pages/Monitor/View/Layout.tsx")).toContain(
      "<Suspense fallback={<PageSkeleton />}> <Outlet context={outletContext} /> </Suspense> </ModelPage>",
    );
    // Both of the section layout's shells: the list pages' and a record's.
    expect(
      dense("Pages/Monitor/Layout.tsx").split(
        "<Suspense fallback={<PageSkeleton />}> <Outlet /> </Suspense>",
      ).length,
    ).toBe(3);
  });
});

describe("opening the monitors' pages", () => {
  test("the routes draw no page at the section's own URL, where App.tsx draws the list, and fetch no page's code", async () => {
    renderAt(BASE);

    // What the routes import ran; the list's module never did.
    await waitFor(() => {
      expect([...ran].sort()).toEqual([
        "Components/Workspace/WorkspaceConnectionsOverview",
        "Pages/Monitor/View/Layout",
      ]);
    });
    expect(screen.queryByTestId("page")).not.toBeInTheDocument();
    expect(fetchedWhenOpened()).toEqual([]);
    expect(sectionFallbacks).toBe(0);
  });

  test("a new monitor's page fetches its own code alone, and no list's", async () => {
    renderAt(`${BASE}/create`);

    const page: HTMLElement = await pageDrawn("Pages/Monitor/Create");

    expect(page).toHaveAttribute(
      "data-page-route",
      (RouteMap[PageMap.MONITOR_CREATE] as Route).toString(),
    );
    expect(fetchedWhenOpened()).toEqual(["Pages/Monitor/Create"]);
    expect(ran).not.toContain("Pages/Monitor/Monitors");
  });

  test("a link straight to a monitor's tab fetches that tab's code alone, and draws it in the monitor's frame", async () => {
    renderAt(`${BASE}/${MONITOR_ID}/criteria`);

    const page: HTMLElement = await pageDrawn("Pages/Monitor/View/Criteria");

    expect(page).toHaveAttribute(
      "data-page-route",
      (RouteMap[PageMap.MONITOR_VIEW_CRITERIA] as Route).toString(),
    );
    expect(page.closest('[data-testid="monitor-frame"]')).not.toBeNull();
    expect(fetchedWhenOpened()).toEqual(["Pages/Monitor/View/Criteria"]);
    // It waited inside the frame: the section's boundary never showed.
    expect(sectionFallbacks).toBe(0);
  });

  test("opening another tab fetches its code then, and the monitor's frame stays", async () => {
    renderAt(`${BASE}/${MONITOR_ID}`, `${BASE}/${MONITOR_ID}/incidents`);

    await pageDrawn("Pages/Monitor/View/Index");

    expect(fetchedWhenOpened()).toEqual(["Pages/Monitor/View/Index"]);

    fireEvent.click(screen.getByText("Open page"));

    const page: HTMLElement = await pageDrawn("Pages/Monitor/View/Incidents");

    expect(page).toHaveAttribute(
      "data-page-route",
      (RouteMap[PageMap.MONITOR_VIEW_INCIDENTS] as Route).toString(),
    );
    expect(fetchedWhenOpened()).toEqual([
      "Pages/Monitor/View/Index",
      "Pages/Monitor/View/Incidents",
    ]);
    expect(frameLifecycle).toEqual({ mounts: 1, unmounts: 0 });
    expect(sectionFallbacks).toBe(0);
  });

  test("a settings page fetches its code when opened", async () => {
    renderAt(`${BASE}/settings/secrets`);

    const page: HTMLElement = await pageDrawn(
      "Pages/Monitor/Settings/MonitorSecrets",
    );

    expect(page).toHaveAttribute(
      "data-page-route",
      (RouteMap[PageMap.MONITORS_SETTINGS_SECRETS] as Route).toString(),
    );
    expect(fetchedWhenOpened()).toEqual([
      "Pages/Monitor/Settings/MonitorSecrets",
    ]);
  });

  test("a Developer page fetches its code when opened, and not with the list", async () => {
    renderAt(`${BASE}/developer/terraform`);

    await pageDrawn(DEVELOPER_PAGE);

    expect(fetchedWhenOpened()).toEqual([DEVELOPER_PAGE]);
    expect(sectionFallbacks).toBe(0);
  });
});
