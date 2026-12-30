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
  act,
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
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import type PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import type { ComponentProps as MasterPageProps } from "../../../../App/FeatureSet/Dashboard/src/Components/MasterPage/MasterPage";
import type Project from "../../../Models/DatabaseModels/Project";
import Route from "../../../Types/API/Route";
import { CHUNK_LOAD_RELOAD_STORAGE_KEY } from "../../../UI/Components/ErrorBoundary";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Render the real App, router, Suspense and error boundary. Mock page bodies at
 * the module boundary so we can observe when each import actually executes,
 * without making API calls or importing every feature's UI into this suite.
 */
const dashboardSource: string = "../../../../App/FeatureSet/Dashboard/src";
const project: Project = { _id: "project-one", name: "Project One" } as Project;
const homePath: string = "/dashboard/project-one/home/";
// A project's address as a browser has it: its id is a UUID.
const realProjectPath: string =
  "/dashboard/5b0d4bfa-3c1e-4d7b-9a55-0c5a4c0d9e11";
const loadedPages: Array<string> = [];
// Each route bundle, as its code ran: when App.tsx fetched it.
const loadedRouteBundles: Array<string> = [];
/*
 * What waits for the page to settle (whenShellSettled): run when a test
 * says the page has settled, not after the delay.
 */
const settledCallbacks: Array<() => void> = [];
const eagerPages: Array<string> = [];
// Home, a file of its own (#22229): how often it was fetched, and whether it arrives.
let homeFetches: number = 0;
let isHomeFailing: boolean = false;
// How often a page's skeleton was drawn, to see that none flashed by.
let mockSkeletonDraws: number = 0;
const pageProps: Map<
  string,
  PageComponentProps & { onProjectDeleted?: () => Promise<void> }
> = new Map();
const getListMock: MockFunction = getJestMockFunction();
const navigateMock: MockFunction = getJestMockFunction();
const coldAppTestTimeout: number = 300_000;
const lazyLeafFindTimeout: number = 120_000;
let navigateHook: Router.NavigateFunction;
let currentPath: string = homePath;
// The whole location App last drew at: where a forward ended up.
let currentLocation: Router.Location | undefined;
let failingModule: string | undefined;
let suspendedModule: string | undefined;
let pageSuspensionGate: SuspensionGate | undefined;

type PersistentLayoutFamily =
  | "user-profile"
  | "settings"
  | "monitor"
  | "network"
  | "inventory";

interface SuspensionGate {
  promise: Promise<void>;
  resolved: boolean;
  resolve: () => void;
}

interface LayoutLifecycle {
  mounts: number;
  unmounts: number;
  countInitializations: number;
}

const layoutLifecycle: Record<PersistentLayoutFamily, LayoutLifecycle> = {
  "user-profile": { mounts: 0, unmounts: 0, countInitializations: 0 },
  settings: { mounts: 0, unmounts: 0, countInitializations: 0 },
  monitor: { mounts: 0, unmounts: 0, countInitializations: 0 },
  network: { mounts: 0, unmounts: 0, countInitializations: 0 },
  inventory: { mounts: 0, unmounts: 0, countInitializations: 0 },
};

function createSuspensionGate(): SuspensionGate {
  let releasePromise: () => void = (): void => {
    return;
  };

  const gate: SuspensionGate = {
    promise: new Promise<void>((resolve: () => void) => {
      releasePromise = resolve;
    }),
    resolved: false,
    resolve: (): void => {
      gate.resolved = true;
      releasePromise();
    },
  };

  return gate;
}

function resetLayoutLifecycle(): void {
  for (const family of Object.keys(
    layoutLifecycle,
  ) as Array<PersistentLayoutFamily>) {
    layoutLifecycle[family].mounts = 0;
    layoutLifecycle[family].unmounts = 0;
    layoutLifecycle[family].countInitializations = 0;
  }
}

const MockLayoutCountInitializer: React.FunctionComponent<{
  family: PersistentLayoutFamily;
}> = (props: { family: PersistentLayoutFamily }): React.ReactElement => {
  React.useEffect(() => {
    layoutLifecycle[props.family].countInitializations++;
  }, []);

  return <span>Side-menu count initialized</span>;
};

const MockPersistentRouteLayout: React.FunctionComponent<{
  family: PersistentLayoutFamily;
}> = (props: { family: PersistentLayoutFamily }): React.ReactElement => {
  const [isCollapsed, setIsCollapsed] = React.useState<boolean>(false);
  const [localNote, setLocalNote] = React.useState<string>("");

  React.useEffect(() => {
    layoutLifecycle[props.family].mounts++;

    return () => {
      layoutLifecycle[props.family].unmounts++;
    };
  }, []);

  return (
    <div data-testid={`${props.family}-app-route-layout`}>
      <aside data-testid={`${props.family}-app-route-side-menu`}>
        <button
          type="button"
          aria-expanded={!isCollapsed}
          onClick={() => {
            setIsCollapsed(!isCollapsed);
          }}
        >
          Toggle {props.family} route section
        </button>
        <label>
          {props.family} route note
          <input
            aria-label={`${props.family} route note`}
            value={localNote}
            onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
              setLocalNote(event.target.value);
            }}
          />
        </label>
        <MockLayoutCountInitializer family={props.family} />
      </aside>
      <main data-testid={`${props.family}-app-route-content`}>
        <React.Suspense
          fallback={<div data-testid="page-loader">Loading page</div>}
        >
          <Router.Outlet />
        </React.Suspense>
      </main>
    </div>
  );
};

const persistentRouteLayoutModules: Array<{
  family: PersistentLayoutFamily;
  module: string;
}> = [
  { family: "user-profile", module: "Global/UserProfile/Layout" },
  { family: "settings", module: "Settings/Layout" },
  { family: "monitor", module: "Monitor/Layout" },
  { family: "network", module: "Network/Layout" },
  { family: "inventory", module: "Inventory/Layout" },
];

const settingsProjectPageModule: string = "Settings/ProjectSettings";

/*
 * SettingsRoutes owns the route tree under test, but most of its leaf page
 * modules are eagerly imported and unrelated to lazy-route wiring. Mock those
 * bodies so this focused suite does not transform every Settings feature just
 * to reach the independently lazy Danger Zone leaf.
 */
const settingsEagerLeafModules: Array<string> = [
  "Settings/APIKeys",
  "Settings/APIKeyView",
  "Settings/TelemetryIngestionKeys",
  "Settings/TelemetryIngestionKeyView",
  "Settings/TelemetrySettings",
  "Settings/Labels",
  "Settings/Domains",
  "Settings/Billing",
  "Settings/SSO",
  "Settings/SCIM",
  "Settings/NotificationLogs",
  "Settings/NotificationSettings",
  "Settings/Invoices",
  "Settings/MicrosoftTeamsIntegration",
  "Settings/UsageHistory",
  "Settings/SlackIntegration",
  "Settings/MobileApps",
  "Settings/AuditLogs",
  "Settings/AuditLogsSettings",
  "Settings/LlmProviders",
  "Settings/LlmProviderView",
  "Settings/AIFeatures",
  "Settings/AICredits",
  "Settings/AILogs",
  "Settings/McpServer",
];

/*
 * The products Home's old list addresses forward to (Routes/MovedHomeRoutes):
 * Home is one page with no side menu, and keeps no lists of its own (#6857).
 */
const homeForwardRouteBundles: Array<string> = [
  "IncidentsRoutes",
  "AlertRoutes",
  "ScheduleMaintenanceEventsRoutes",
];

const persistentSharedRouteBundles: Array<string> = [
  "MonitorsRoutes",
  "MonitorGroupRoutes",
  "NetworkDeviceRoutes",
  "NetworkSiteRoutes",
  "InventoryRoutes",
  "TopologyRoutes",
];

interface ProductRouteBundleCase {
  page: PageMap;
  module: string;
}

const productRouteBundles: Array<ProductRouteBundleCase> = [
  // The list is a page of its own (#12722): its routes open a new monitor.
  { page: PageMap.MONITOR_CREATE, module: "MonitorsRoutes" },
  { page: PageMap.STATUS_PAGES, module: "StatusPagesRoutes" },
  { page: PageMap.ON_CALL_DUTY, module: "OnCallDutyRoutes" },
];

interface ProductSwitchCase {
  initial: ProductRouteBundleCase;
  target: ProductRouteBundleCase;
}

const productSwitchCases: Array<ProductSwitchCase> = [
  { initial: productRouteBundles[0]!, target: productRouteBundles[1]! },
  { initial: productRouteBundles[1]!, target: productRouteBundles[2]! },
  { initial: productRouteBundles[2]!, target: productRouteBundles[0]! },
];

interface PageCase {
  page: PageMap;
  module: string;
}

const secondaryPages: Array<PageCase> = [
  { page: PageMap.PROJECT_SSO, module: "Onboarding/SSO" },
  { page: PageMap.AI_COPILOT, module: "AICopilot/AICopilot" },
  { page: PageMap.AI_COPILOT_CONVERSATION, module: "AICopilot/AICopilot" },
  { page: PageMap.SETTINGS_DANGERZONE, module: "Settings/DangerZone" },
  { page: PageMap.USER_PROFILE_PICTURE, module: "Global/UserProfile/Picture" },
  { page: PageMap.USER_PROFILE_OVERVIEW, module: "Global/UserProfile/Index" },
  {
    page: PageMap.USER_PROFILE_PASSWORD,
    module: "Global/UserProfile/Password",
  },
  { page: PageMap.USER_PASSKEYS, module: "Global/UserProfile/Passkeys" },
  {
    page: PageMap.USER_TWO_FACTOR_AUTH,
    module: "Global/UserProfile/TwoFactorAuth",
  },
  {
    page: PageMap.USER_ACTIVE_SESSIONS,
    module: "Global/UserProfile/ActiveSessions",
  },
  {
    page: PageMap.USER_PROFILE_DELETE,
    module: "Global/UserProfile/DeleteAccount",
  },
  { page: PageMap.PROJECT_INVITATIONS, module: "Global/ProjectInvitations" },
  { page: PageMap.ACTIVE_INCIDENTS, module: "Global/ActiveIncidents" },
  { page: PageMap.ACTIVE_ALERTS, module: "Global/ActiveAlerts" },
  { page: PageMap.ACTIVE_ALERT_EPISODES, module: "Global/ActiveAlertEpisodes" },
  {
    page: PageMap.ACTIVE_INCIDENT_EPISODES,
    module: "Global/ActiveIncidentEpisodes",
  },
  { page: PageMap.MY_ON_CALL_POLICIES, module: "Global/MyOnCallPolicies" },
  // The monitors list, an area of its own, not the monitors routes (#12722).
  { page: PageMap.MONITORS, module: "Monitor/Monitors" },
];

jest.mock("../../../UI/Config", () => {
  return {
    BILLING_ENABLED: false,
    APP_API_URL: {
      toString: () => {
        return "http://localhost/api";
      },
    },
  };
});

jest.mock("../../../UI/Utils/ErrorSupportBundle", () => {
  return { downloadErrorSupportBundle: jest.fn() };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyMessage: (error: Error) => {
        return error.message;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      setNavigateHook: (hook: Router.NavigateFunction) => {
        navigateHook = hook;
      },
      setLocation: (location: Router.Location) => {
        currentPath = location.pathname;
        currentLocation = location;
      },
      setParams: jest.fn(),
      getCurrentRoute: () => {
        return new Route(currentPath);
      },
      navigate: (route: Route) => {
        navigateMock(route);
        navigateHook(route.toString());
      },
    },
  };
});

/*
 * The project in the address, as the real one reads it first: a forward
 * (MovedPageRedirect) fills its new address's project from it.
 */
jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      setCurrentProject: jest.fn(),
      getProjectIdFromUrl: jest.fn(() => {
        return null;
      }),
      getCurrentProjectId: (): string | null => {
        return currentPath.match(/^\/dashboard\/([^/]+)\//)?.[1] || null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/GlobalEvents", () => {
  return {
    __esModule: true,
    default: { addEventListener: jest.fn(), removeEventListener: jest.fn() },
  };
});

jest.mock("../../../Models/DatabaseModels/Project", () => {
  return { __esModule: true, default: class Project {} };
});

jest.mock("../../../Models/DatabaseModels/BillingPaymentMethod", () => {
  return { __esModule: true, default: class BillingPaymentMethod {} };
});

jest.mock("../../../UI/Components/Page/PageSkeleton", () => {
  return {
    __esModule: true,
    default: () => {
      mockSkeletonDraws++;
      return <div data-testid="page-loader">Loading page</div>;
    },
  };
});

function pathFor(page: PageMap): string {
  return RouteMap[page]!.toString()
    .replace(":projectId", "project-one")
    .replace(":id", "conversation-one");
}

interface AppRouteWiringCase {
  family: PersistentLayoutFamily;
  initialPage: PageMap;
  initialContent: string;
  targetPage: PageMap;
  targetModule: string;
}

const appRouteWiringCases: Array<AppRouteWiringCase> = [
  {
    family: "user-profile",
    initialPage: PageMap.USER_PROFILE_OVERVIEW,
    initialContent: "Global/UserProfile/Index",
    targetPage: PageMap.USER_PROFILE_PASSWORD,
    targetModule: "Global/UserProfile/Password",
  },
  {
    family: "settings",
    initialPage: PageMap.SETTINGS,
    initialContent: "Settings/ProjectSettings",
    targetPage: PageMap.SETTINGS_DANGERZONE,
    targetModule: "Settings/DangerZone",
  },
  {
    family: "monitor",
    initialPage: PageMap.MONITORS,
    initialContent: "Monitor/Monitors",
    targetPage: PageMap.MONITOR_GROUPS,
    targetModule: "Routes/MonitorGroupRoutes",
  },
  {
    family: "network",
    initialPage: PageMap.NETWORK_DEVICES,
    initialContent: "Routes/NetworkDeviceRoutes",
    targetPage: PageMap.NETWORK_SITES,
    targetModule: "Routes/NetworkSiteRoutes",
  },
  {
    family: "inventory",
    initialPage: PageMap.INVENTORY,
    initialContent: "Routes/InventoryRoutes",
    targetPage: PageMap.TOPOLOGY,
    targetModule: "Routes/TopologyRoutes",
  },
];

function mockSecondaryPage(module: string): void {
  jest.doMock(`${dashboardSource}/Pages/${module}`, () => {
    loadedPages.push(module);
    if (module === failingModule) {
      throw new Error("Failed to fetch dynamically imported module");
    }
    return {
      __esModule: true,
      default: (props: PageComponentProps): React.ReactElement => {
        pageProps.set(module, props);

        const gate: SuspensionGate | undefined = pageSuspensionGate;
        if (module === suspendedModule && gate && !gate.resolved) {
          throw gate.promise;
        }

        return <div data-testid="secondary-page">{module}</div>;
      },
    };
  });
}

function mockRouteBundle(module: string): void {
  const moduleName: string = `Routes/${module}`;

  jest.doMock(`${dashboardSource}/Routes/${module}`, () => {
    loadedRouteBundles.push(moduleName);

    return {
      __esModule: true,
      default: (): React.ReactElement => {
        const gate: SuspensionGate | undefined = pageSuspensionGate;
        if (moduleName === suspendedModule && gate && !gate.resolved) {
          throw gate.promise;
        }

        return <div data-testid="secondary-route-bundle">{moduleName}</div>;
      },
    };
  });
}

function mockPersistentRouteLayouts(): void {
  for (const layout of persistentRouteLayoutModules) {
    jest.doMock(`${dashboardSource}/Pages/${layout.module}`, () => {
      return {
        __esModule: true,
        default: (): React.ReactElement => {
          return <MockPersistentRouteLayout family={layout.family} />;
        },
      };
    });
  }

  // Home's frame: one page, no side menu, so a plain pass-through to it.
  jest.doMock(`${dashboardSource}/Pages/Home/Layout`, () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return (
          <div data-testid="home-layout">
            <Router.Outlet />
          </div>
        );
      },
    };
  });

  jest.doMock(`${dashboardSource}/Pages/${settingsProjectPageModule}`, () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div>Settings/ProjectSettings</div>;
      },
    };
  });

  for (const module of settingsEagerLeafModules) {
    jest.doMock(`${dashboardSource}/Pages/${module}`, () => {
      return {
        __esModule: true,
        default: (): React.ReactElement => {
          return <div>{module}</div>;
        },
      };
    });
  }
}

beforeEach(() => {
  // Each test starts with a cold module cache, like a fresh dashboard document.
  jest.resetModules();
  jest.clearAllMocks();
  loadedPages.length = 0;
  loadedRouteBundles.length = 0;
  settledCallbacks.length = 0;
  eagerPages.length = 0;
  homeFetches = 0;
  isHomeFailing = false;
  mockSkeletonDraws = 0;
  pageProps.clear();
  failingModule = undefined;
  suspendedModule = undefined;
  pageSuspensionGate = undefined;
  resetLayoutLifecycle();
  currentPath = homePath;
  currentLocation = undefined;
  getListMock.mockResolvedValue({ data: [project], count: 1 });
  sessionStorage.clear();

  // Keep the renderer and router on the same React instance after resetting.
  jest.doMock("react", () => {
    return React;
  });
  jest.doMock("react-router-dom", () => {
    return Router;
  });
  mockPersistentRouteLayouts();
  jest.doMock(`${dashboardSource}/Components/Shell/ShellSurface`, () => {
    return {
      ...(jest.requireActual(
        `${dashboardSource}/Components/Shell/ShellSurface`,
      ) as Record<string, unknown>),
      whenShellSettled: (callback: () => void): (() => void) => {
        settledCallbacks.push(callback);

        return () => {
          const index: number = settledCallbacks.indexOf(callback);

          if (index >= 0) {
            settledCallbacks.splice(index, 1);
          }
        };
      },
    };
  });

  for (const module of new Set(
    secondaryPages.map((page: PageCase): string => {
      return page.module;
    }),
  )) {
    mockSecondaryPage(module);
  }

  for (const module of new Set([
    ...homeForwardRouteBundles,
    ...persistentSharedRouteBundles,
    ...productRouteBundles.map((route: ProductRouteBundleCase): string => {
      return route.module;
    }),
  ])) {
    mockRouteBundle(module);
  }

  jest.doMock(`${dashboardSource}/Pages/Home/Home`, () => {
    homeFetches++;
    if (isHomeFailing) {
      throw new Error("Failed to fetch dynamically imported module");
    }
    return {
      __esModule: true,
      default: (props: PageComponentProps): React.ReactElement => {
        pageProps.set("Home/Home", props);
        return <div data-testid="home-page">Home/Home</div>;
      },
    };
  });

  for (const module of [
    "Onboarding/Welcome",
    "Logout/Logout",
    "PageNotFound/PageNotFound",
  ]) {
    jest.doMock(`${dashboardSource}/Pages/${module}`, () => {
      eagerPages.push(module);
      return {
        __esModule: true,
        default: (props: PageComponentProps): React.ReactElement => {
          pageProps.set(module, props);
          return <div data-testid="eager-page">{module}</div>;
        },
      };
    });
  }

  for (const module of [
    "AIChat/AskAiPanel",
    "CommandPalette/DashboardCommandPalette",
    "KeyboardShortcuts/DashboardKeyboardShortcuts",
    "UserTimezone/UserTimezoneInit",
  ]) {
    jest.doMock(`${dashboardSource}/Components/${module}`, () => {
      return {
        __esModule: true,
        default: () => {
          return null;
        },
      };
    });
  }

  jest.doMock(`${dashboardSource}/Components/MasterPage/MasterPage`, () => {
    return {
      __esModule: true,
      default: (props: MasterPageProps): React.ReactElement => {
        return (
          <div>
            <header>Dashboard shell</header>
            <button
              onClick={() => {
                props.onProjectSelected(project);
              }}
            >
              Select project
            </button>
            <div data-testid="project-count">{props.projects.length}</div>
            {props.children}
          </div>
        );
      },
    };
  });

  jest.doMock(`${dashboardSource}/Routes/InitRoutes`, () => {
    return {
      __esModule: true,
      default: () => {
        return <div>Project selection</div>;
      },
    };
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  sessionStorage.clear();
});

interface AppModule {
  default: React.FunctionComponent;
  fetchHomeIfFirst: (pathname: string) => void;
}

function loadApp(): AppModule {
  return jest.requireActual(`${dashboardSource}/App`) as AppModule;
}

// What App.tsx waits for before it fetches what the first page did not need.
async function letThePageSettle(): Promise<void> {
  await waitFor(() => {
    expect(settledCallbacks.length).toBeGreaterThan(0);
  });
  await act(async () => {
    for (const callback of [...settledCallbacks]) {
      callback();
    }
  });
}

// Lets a file asked for arrive, and what waits for it draw.
async function letFilesArrive(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
}

/*
 * Production explicitly opts out of router transitions so a pending lazy
 * product reveals the existing Suspense fallback instead of leaving the old
 * product painted. Keep false as this helper's default so navigation tests
 * exercise the production scheduler. A test can still pass true when it
 * deliberately needs React Router's concurrent behavior.
 *
 * Every react-router v7 router wraps its location update in
 * React.startTransition unless it is told not to (BrowserRouter and
 * MemoryRouter both take `useTransitions`). Under a transition React keeps
 * the previous UI on screen while the new subtree suspends, and it only
 * shows a fallback for a boundary the navigation itself mounted - so a
 * PERSISTENT layout's boundary, which is exactly what the wiring cases
 * below are about, never renders its loader and the assertion times out
 * against a right pane still showing the page it started on.
 *
 * These two branches used to differ by a v7 future flag, which was removed
 * when it stopped being a flag; the parameter outlived its wiring and both
 * branches became the same render.
 */
function renderApp(path: string, useRouterTransition: boolean = false): void {
  const App: React.FunctionComponent = loadApp().default;

  render(
    <Router.MemoryRouter
      initialEntries={[path]}
      useTransitions={useRouterTransition}
    >
      <App />
    </Router.MemoryRouter>,
  );
}

function expectPageNotVisible(pageText: string): void {
  const page: HTMLElement | null = screen.queryByText(pageText);

  if (page) {
    expect(page).not.toBeVisible();
  }
}

describe("dashboard secondary page loading", () => {
  test("production BrowserRouter keeps route updates synchronous so Suspense can reveal the page loader", () => {
    const indexSource: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Dashboard/src/Index.tsx",
      ),
      "utf8",
    );
    const browserRouterTags: Array<string> =
      indexSource.match(/<BrowserRouter\b[^>]*>/g) || [];

    expect(browserRouterTags).toHaveLength(1);
    expect(browserRouterTags[0]).toMatch(
      /\buseTransitions\s*=\s*\{\s*false\s*\}/,
    );
  });

  test(
    "renders Home without loading any secondary leaf modules",
    async () => {
      renderApp(homePath);

      // Its own code is on its way: the skeleton, in Home's frame.
      expect(screen.getByTestId("home-layout")).toContainElement(
        screen.getByTestId("page-loader"),
      );
      expect(
        await screen.findByTestId(
          "home-page",
          {},
          { timeout: lazyLeafFindTimeout },
        ),
      ).toBeInTheDocument();
      expect(screen.queryByTestId("page-loader")).not.toBeInTheDocument();
      await waitFor(() => {
        expect(screen.getByTestId("project-count")).toHaveTextContent("1");
      });
      expect(loadedPages).toEqual([]);
      /*
       * What every page loads with the app: three small pages. Home was
       * the fourth, and most of what every page waited for (#22229).
       */
      expect(eagerPages).toEqual([
        "Onboarding/Welcome",
        "Logout/Logout",
        "PageNotFound/PageNotFound",
      ]);
      expect(homeFetches).toBe(1);
      expect(pageProps.get("Home/Home")).toMatchObject({
        projects: [project],
        isLoadingProjects: false,
      });
    },
    coldAppTestTimeout,
  );

  test.each(secondaryPages)(
    "loads only $module for a direct $page navigation and keeps its props",
    async (page: PageCase) => {
      renderApp(pathFor(page.page));

      expect(screen.getByTestId("page-loader")).toBeInTheDocument();
      expect(screen.getByText("Dashboard shell")).toBeInTheDocument();
      expect(
        await screen.findByTestId(
          "secondary-page",
          {},
          { timeout: lazyLeafFindTimeout },
        ),
      ).toHaveTextContent(page.module);
      expect(screen.queryByTestId("page-loader")).not.toBeInTheDocument();
      expect(loadedPages).toEqual([page.module]);
      expect(pageProps.get(page.module)).toMatchObject({
        currentProject: null,
        hasPaymentMethod: true,
      });
      expect(pageProps.get(page.module)!.pageRoute.toString()).toBe(
        RouteMap[page.page]!.toString(),
      );

      fireEvent.click(screen.getByRole("button", { name: "Select project" }));
      await waitFor(() => {
        expect(pageProps.get(page.module)!.currentProject).toBe(project);
      });
      expect(pageProps.get(page.module)!.pageRoute.toString()).toBe(
        RouteMap[page.page]!.toString(),
      );
      expect(loadedPages).toEqual([page.module]);
      expect(navigateMock).not.toHaveBeenCalled();
    },
    coldAppTestTimeout,
  );

  test("loads pages when navigating from Home and reuses them on return", async () => {
    renderApp(homePath);
    await waitFor(() => {
      expect(screen.getByTestId("project-count")).toHaveTextContent("1");
    });
    expect(loadedPages).toEqual([]);

    await act(async () => {
      navigateHook(pathFor(PageMap.USER_PROFILE_OVERVIEW));
    });
    expect(await screen.findByTestId("secondary-page")).toHaveTextContent(
      "Global/UserProfile/Index",
    );
    await act(async () => {
      navigateHook(pathFor(PageMap.ACTIVE_ALERTS));
    });
    expect(await screen.findByTestId("secondary-page")).toHaveTextContent(
      "Global/ActiveAlerts",
    );
    await act(async () => {
      navigateHook(pathFor(PageMap.USER_PROFILE_OVERVIEW));
    });
    expect(screen.getByTestId("secondary-page")).toHaveTextContent(
      "Global/UserProfile/Index",
    );
    expect(loadedPages).toEqual([
      "Global/UserProfile/Index",
      "Global/ActiveAlerts",
    ]);
  });

  test.each(productSwitchCases)(
    "replaces a pending $initial.module product with the loader before $target.module is ready",
    async (routeCase: ProductSwitchCase) => {
      const gate: SuspensionGate = createSuspensionGate();
      suspendedModule = "Routes/" + routeCase.target.module;
      pageSuspensionGate = gate;

      renderApp(pathFor(routeCase.initial.page));

      const initialModuleName: string = "Routes/" + routeCase.initial.module;
      const targetModuleName: string = "Routes/" + routeCase.target.module;

      expect(await screen.findByText(initialModuleName)).toBeVisible();
      expect(screen.queryByTestId("page-loader")).not.toBeInTheDocument();

      await act(async () => {
        navigateHook(pathFor(routeCase.target.page));
      });

      expect(screen.getByTestId("page-loader")).toBeVisible();
      expect(screen.getByText("Dashboard shell")).toBeInTheDocument();
      expectPageNotVisible(initialModuleName);
      expectPageNotVisible(targetModuleName);

      await act(async () => {
        gate.resolve();
        await gate.promise;
      });

      expect(await screen.findByText(targetModuleName)).toBeInTheDocument();
      expect(screen.queryByTestId("page-loader")).not.toBeInTheDocument();
      expectPageNotVisible(initialModuleName);
    },
  );

  test("keeps the loader on the latest product when navigating again before the first product is ready", async () => {
    const statusPagesGate: SuspensionGate = createSuspensionGate();
    suspendedModule = "Routes/StatusPagesRoutes";
    pageSuspensionGate = statusPagesGate;

    renderApp(pathFor(PageMap.MONITOR_CREATE));
    expect(
      await screen.findByText("Routes/MonitorsRoutes"),
    ).toBeInTheDocument();

    const statusPagesPath: string = pathFor(PageMap.STATUS_PAGES);
    await act(async () => {
      navigateHook(statusPagesPath);
    });

    expect(currentPath).toBe(statusPagesPath);
    expect(screen.getByTestId("page-loader")).toBeVisible();
    expect(screen.getByText("Dashboard shell")).toBeInTheDocument();
    expectPageNotVisible("Routes/MonitorsRoutes");

    const onCallGate: SuspensionGate = createSuspensionGate();
    suspendedModule = "Routes/OnCallDutyRoutes";
    pageSuspensionGate = onCallGate;

    const onCallPath: string = pathFor(PageMap.ON_CALL_DUTY);
    await act(async () => {
      navigateHook(onCallPath);
    });

    expect(currentPath).toBe(onCallPath);
    expect(screen.getByTestId("page-loader")).toBeVisible();
    expectPageNotVisible("Routes/StatusPagesRoutes");

    await act(async () => {
      statusPagesGate.resolve();
      await statusPagesGate.promise;
    });

    expect(currentPath).toBe(onCallPath);
    expect(screen.getByTestId("page-loader")).toBeVisible();
    expectPageNotVisible("Routes/StatusPagesRoutes");
    expectPageNotVisible("Routes/OnCallDutyRoutes");

    await act(async () => {
      onCallGate.resolve();
      await onCallGate.promise;
    });

    expect(
      await screen.findByText("Routes/OnCallDutyRoutes"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("page-loader")).not.toBeInTheDocument();
    expectPageNotVisible("Routes/StatusPagesRoutes");
  });

  test.each(appRouteWiringCases)(
    "$family child routes stay inside their persistent layout in the real App route tree",
    async (routeCase: AppRouteWiringCase) => {
      const gate: SuspensionGate = createSuspensionGate();
      suspendedModule = routeCase.targetModule;
      pageSuspensionGate = gate;

      /*
       * Transitions off, so the controlled lazy child actually exposes the
       * layout's nearest Suspense fallback - see renderApp. What is under
       * test is WHERE that boundary sits, not how React schedules it.
       */
      renderApp(pathFor(routeCase.initialPage), false);
      expect(
        await screen.findByText(routeCase.initialContent),
      ).toBeInTheDocument();

      const sideMenu: HTMLElement = screen.getByTestId(
        `${routeCase.family}-app-route-side-menu`,
      );
      const rightPane: HTMLElement = screen.getByTestId(
        `${routeCase.family}-app-route-content`,
      );
      const sectionToggle: HTMLElement = screen.getByRole("button", {
        name: `Toggle ${routeCase.family} route section`,
      });
      const localNote: HTMLInputElement = screen.getByLabelText(
        `${routeCase.family} route note`,
      ) as HTMLInputElement;

      fireEvent.click(sectionToggle);
      fireEvent.change(localNote, {
        target: { value: "preserve App route state" },
      });

      expect(sectionToggle).toHaveAttribute("aria-expanded", "false");
      expect(localNote).toHaveValue("preserve App route state");
      expect(layoutLifecycle[routeCase.family]).toEqual({
        mounts: 1,
        unmounts: 0,
        countInitializations: 1,
      });

      await act(async () => {
        navigateHook(pathFor(routeCase.targetPage));
      });

      const loader: HTMLElement = await screen.findByTestId("page-loader");

      /*
       * These assertions exercise App.tsx (and SettingsRoutes for Danger),
       * rather than a hand-built route tree. Making a leaf route a sibling of
       * its layout moves this loader to App's outer boundary, disconnects this
       * exact menu node and resets both pieces of local state.
       */
      expect(rightPane).toContainElement(loader);
      expect(sideMenu).toBe(
        screen.getByTestId(`${routeCase.family}-app-route-side-menu`),
      );
      expect(sideMenu.isConnected).toBe(true);
      expect(sideMenu).toBeVisible();
      expect(rightPane).toBeVisible();
      expect(loader).toBeVisible();
      expect(sectionToggle).toHaveAttribute("aria-expanded", "false");
      expect(localNote).toHaveValue("preserve App route state");
      expect(layoutLifecycle[routeCase.family]).toEqual({
        mounts: 1,
        unmounts: 0,
        countInitializations: 1,
      });

      await act(async () => {
        gate.resolve();
        await gate.promise;
      });

      expect(
        await screen.findByText(routeCase.targetModule),
      ).toBeInTheDocument();
      expect(screen.queryByTestId("page-loader")).not.toBeInTheDocument();
      expect(sideMenu).toBe(
        screen.getByTestId(`${routeCase.family}-app-route-side-menu`),
      );
      expect(rightPane).toBe(
        screen.getByTestId(`${routeCase.family}-app-route-content`),
      );
      expect(sectionToggle).toHaveAttribute("aria-expanded", "false");
      expect(localNote).toHaveValue("preserve App route state");
      expect(layoutLifecycle[routeCase.family]).toEqual({
        mounts: 1,
        unmounts: 0,
        countInitializations: 1,
      });
    },
  );

  test("preserves the project-deleted callback on the deferred danger zone page", async () => {
    renderApp(pathFor(PageMap.SETTINGS_DANGERZONE));
    await screen.findByTestId("secondary-page");
    fireEvent.click(screen.getByRole("button", { name: "Select project" }));
    expect(pageProps.get("Settings/DangerZone")!.currentProject).toBe(project);
    getListMock.mockResolvedValueOnce({ data: [], count: 0 });

    await act(async () => {
      await pageProps.get("Settings/DangerZone")!.onProjectDeleted!();
    });

    expect(await screen.findByText("Project selection")).toBeInTheDocument();
    expect(getListMock).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("project-count")).toHaveTextContent("0");
    expect(navigateMock.mock.calls[0]![0].toString()).toBe(
      RouteMap[PageMap.INIT]!.toString(),
    );
  });

  /*
   * Home is one page with no side menu (#6857): its old lists' addresses -
   * in bookmarks, browser history and pasted links - forward to the
   * products' own lists, through App.tsx's real route tree. Home itself
   * (…/home/) outranks the forward, which only gets what is under it.
   */
  test(
    "an old Home list address opens its product's own list, keeping the query and the hash",
    async () => {
      renderApp("/dashboard/project-one/home/active-alerts?page=2#top");

      expect(
        await screen.findByText(
          "Routes/AlertRoutes",
          {},
          { timeout: lazyLeafFindTimeout },
        ),
      ).toBeInTheDocument();
      expect({
        pathname: currentLocation?.pathname,
        search: currentLocation?.search,
        hash: currentLocation?.hash,
      }).toEqual({
        pathname: "/dashboard/project-one/alerts/unresolved",
        search: "?page=2",
        hash: "#top",
      });
      // Home's frame and page never drew on the way.
      expect(screen.queryByTestId("home-layout")).not.toBeInTheDocument();
      expect(pageProps.has("Home/Home")).toBe(false);
      expect(navigateMock).not.toHaveBeenCalled();
    },
    coldAppTestTimeout,
  );

  test(
    "Home's address without its slash is Home itself, not forwarded",
    async () => {
      renderApp("/dashboard/project-one/home");

      const home: HTMLElement = await screen.findByTestId(
        "home-page",
        {},
        { timeout: lazyLeafFindTimeout },
      );
      expect(screen.getByTestId("home-layout")).toContainElement(home);
      expect(currentPath).toBe("/dashboard/project-one/home");
    },
    coldAppTestTimeout,
  );

  test(
    "an address under Home that never was a page lands on Home",
    async () => {
      renderApp("/dashboard/project-one/home/not-a-page");

      expect(
        await screen.findByTestId(
          "home-page",
          {},
          { timeout: lazyLeafFindTimeout },
        ),
      ).toBeInTheDocument();
      expect(currentPath).toBe(homePath);
      expect(screen.queryByText("Routes/AlertRoutes")).not.toBeInTheDocument();
    },
    coldAppTestTimeout,
  );

  test(
    "the monitors' list loads alone, not with the monitors' routes, and fetches them once it has settled (#12722)",
    async () => {
      renderApp(pathFor(PageMap.MONITORS));

      expect(
        await screen.findByTestId(
          "secondary-page",
          {},
          { timeout: lazyLeafFindTimeout },
        ),
      ).toHaveTextContent("Monitor/Monitors");
      // Inside the monitors' side menu, as every monitor page is.
      expect(screen.getByTestId("monitor-app-route-content")).toContainElement(
        screen.getByTestId("secondary-page"),
      );
      expect(loadedPages).toEqual(["Monitor/Monitors"]);
      expect(loadedRouteBundles).not.toContain("Routes/MonitorsRoutes");

      // Once the list has settled, the routes are fetched, unasked.
      await waitFor(() => {
        expect(settledCallbacks.length).toBeGreaterThan(0);
      });
      await act(async () => {
        for (const callback of [...settledCallbacks]) {
          callback();
        }
      });
      await waitFor(() => {
        expect(loadedRouteBundles).toContain("Routes/MonitorsRoutes");
      });
      // The list stays; nothing else drew.
      expect(screen.getByTestId("secondary-page")).toHaveTextContent(
        "Monitor/Monitors",
      );
      expect(screen.queryByText("Routes/MonitorsRoutes")).toBeNull();

      // A new monitor then opens on the routes already there.
      await act(async () => {
        navigateHook(pathFor(PageMap.MONITOR_CREATE));
      });
      expect(
        await screen.findByText("Routes/MonitorsRoutes"),
      ).toBeInTheDocument();
      expect(
        loadedRouteBundles.filter((bundle: string): boolean => {
          return bundle === "Routes/MonitorsRoutes";
        }),
      ).toHaveLength(1);
    },
    coldAppTestTimeout,
  );

  test("a new monitor's page opens on the monitors' routes without the list's code (#12722)", async () => {
    renderApp(pathFor(PageMap.MONITOR_CREATE));

    expect(
      await screen.findByText(
        "Routes/MonitorsRoutes",
        {},
        { timeout: lazyLeafFindTimeout },
      ),
    ).toBeInTheDocument();
    expect(loadedPages).not.toContain("Monitor/Monitors");
  });

  test("contains a failed page import and recovers when navigating Home", async () => {
    failingModule = "Global/UserProfile/Index";
    // Exercise fallback after the existing one-reload chunk recovery is exhausted.
    sessionStorage.setItem(
      CHUNK_LOAD_RELOAD_STORAGE_KEY,
      Date.now().toString(),
    );
    jest.spyOn(console, "error").mockImplementation(() => {
      return;
    });
    renderApp(pathFor(PageMap.USER_PROFILE_OVERVIEW));

    expect(
      await screen.findByTestId("error-boundary-fallback"),
    ).toBeInTheDocument();
    expect(screen.getByText("Dashboard shell")).toBeInTheDocument();
    expect(
      screen.getByTestId("error-boundary-error-message"),
    ).toHaveTextContent("Failed to fetch dynamically imported module");
    expect(loadedPages).toEqual(["Global/UserProfile/Index"]);

    await act(async () => {
      navigateHook(homePath);
    });

    expect(await screen.findByTestId("home-page")).toBeInTheDocument();
    expect(
      screen.queryByTestId("error-boundary-fallback"),
    ).not.toBeInTheDocument();
    expect(screen.getByText("Dashboard shell")).toBeInTheDocument();
  });
});

/*
 * HOME, A FILE OF ITS OWN (#22229).
 *
 * It was loaded with the app on purpose, so that it drew at once wherever
 * somebody came from. That kept every other page waiting for Home's cards
 * and the counting behind them, 140 to 180 KB as a browser is sent them.
 * It still draws at once, without the other pages waiting: whoever starts
 * there has it fetched before App draws, and everybody else once their
 * first page has settled.
 */
describe("Home's own file", () => {
  test(
    "another page never waits for it: it is fetched once the page has settled, and Home then draws at once",
    async () => {
      renderApp(pathFor(PageMap.USER_PROFILE_OVERVIEW));

      expect(
        await screen.findByTestId(
          "secondary-page",
          {},
          { timeout: lazyLeafFindTimeout },
        ),
      ).toHaveTextContent("Global/UserProfile/Index");
      expect(homeFetches).toBe(0);

      await letThePageSettle();
      await waitFor(() => {
        expect(homeFetches).toBe(1);
      });
      await letFilesArrive();
      // The page stays as it was.
      expect(screen.getByTestId("secondary-page")).toHaveTextContent(
        "Global/UserProfile/Index",
      );

      mockSkeletonDraws = 0;
      await act(async () => {
        navigateHook(homePath);
      });

      expect(screen.getByTestId("home-page")).toBeInTheDocument();
      expect(mockSkeletonDraws).toBe(0);
      expect(homeFetches).toBe(1);
    },
    coldAppTestTimeout,
  );

  test(
    "is not fetched while the list of projects is still on its way: that and the page go first",
    async () => {
      let answerProjects: () => void = (): void => {
        return;
      };
      getListMock.mockReturnValue(
        new Promise((resolve: (value: unknown) => void) => {
          answerProjects = (): void => {
            resolve({ data: [project], count: 1 });
          };
        }),
      );
      renderApp(pathFor(PageMap.USER_PROFILE_OVERVIEW));
      await screen.findByTestId(
        "secondary-page",
        {},
        { timeout: lazyLeafFindTimeout },
      );
      expect(settledCallbacks).toHaveLength(0);

      await act(async () => {
        answerProjects();
      });

      await letThePageSettle();
      await waitFor(() => {
        expect(homeFetches).toBe(1);
      });
    },
    coldAppTestTimeout,
  );

  test("opened before the page has settled, it draws the skeleton in Home's frame until its file is there", async () => {
    renderApp(pathFor(PageMap.USER_PROFILE_OVERVIEW));
    await screen.findByTestId("secondary-page");

    act(() => {
      navigateHook(homePath);
    });

    expect(screen.getByTestId("home-layout")).toContainElement(
      screen.getByTestId("page-loader"),
    );
    expect(await screen.findByTestId("home-page")).toBeInTheDocument();
    expect(screen.queryByTestId("page-loader")).not.toBeInTheDocument();

    // Settled now: it is there, and nothing fetches it again.
    await letThePageSettle();
    expect(homeFetches).toBe(1);
  });

  test.each([
    ["/dashboard"],
    ["/dashboard/"],
    [realProjectPath],
    [`${realProjectPath}/`],
    [`${realProjectPath}/home`],
    [`${realProjectPath}/home/`],
  ])(
    "for whoever starts at %s, it is fetched before App draws, and drawn with no skeleton",
    async (address: string) => {
      loadApp().fetchHomeIfFirst(address);
      await letFilesArrive();
      expect(homeFetches).toBe(1);

      renderApp(`${realProjectPath}/home/`);

      expect(screen.getByTestId("home-page")).toBeInTheDocument();
      expect(mockSkeletonDraws).toBe(0);
      await waitFor(() => {
        expect(screen.getByTestId("project-count")).toHaveTextContent("1");
      });
      expect(homeFetches).toBe(1);
    },
    coldAppTestTimeout,
  );

  test.each([
    ["/dashboard/welcome"],
    ["/dashboard/logout"],
    ["/dashboard/user-profile/overview"],
    [`${realProjectPath}/monitors`],
    [`${realProjectPath}/home/setup-health`],
    [`${realProjectPath}/home/active-alerts`],
  ])("is not fetched for whoever starts at %s", async (address: string) => {
    loadApp().fetchHomeIfFirst(address);
    await letFilesArrive();

    expect(homeFetches).toBe(0);
  });

  test("Index.tsx asks for it before it waits for the reader's language", () => {
    const indexSource: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Dashboard/src/Index.tsx",
      ),
      "utf8",
    );
    const asks: number = indexSource.indexOf(
      "\nfetchHomeIfFirst(window.location.pathname);\n",
    );

    expect(asks).toBeGreaterThan(0);
    expect(indexSource.indexOf("\ni18nReady\n")).toBeGreaterThan(asks);
  });

  test("fetched ahead and not there, it says nothing, and is fetched again when it is opened", async () => {
    isHomeFailing = true;
    renderApp(pathFor(PageMap.USER_PROFILE_OVERVIEW));
    await screen.findByTestId("secondary-page");
    await letThePageSettle();
    await waitFor(() => {
      expect(homeFetches).toBe(1);
    });
    await letFilesArrive();

    expect(screen.getByTestId("secondary-page")).toBeInTheDocument();
    expect(
      screen.queryByTestId("error-boundary-fallback"),
    ).not.toBeInTheDocument();

    isHomeFailing = false;
    await act(async () => {
      navigateHook(homePath);
    });

    expect(await screen.findByTestId("home-page")).toBeInTheDocument();
    expect(homeFetches).toBe(2);
  });

  test("opened and not there, it says so where the page would be, and is fetched again the next time", async () => {
    isHomeFailing = true;
    // Past the one reload that follows a file that is gone.
    sessionStorage.setItem(
      CHUNK_LOAD_RELOAD_STORAGE_KEY,
      Date.now().toString(),
    );
    jest.spyOn(console, "error").mockImplementation(() => {
      return;
    });
    renderApp(homePath);

    expect(
      await screen.findByTestId("error-boundary-fallback"),
    ).toBeInTheDocument();
    expect(screen.getByText("Dashboard shell")).toBeInTheDocument();

    await act(async () => {
      navigateHook(pathFor(PageMap.USER_PROFILE_OVERVIEW));
    });
    expect(await screen.findByTestId("secondary-page")).toBeInTheDocument();

    isHomeFailing = false;
    await act(async () => {
      navigateHook(homePath);
    });

    expect(await screen.findByTestId("home-page")).toBeInTheDocument();
    expect(
      screen.queryByTestId("error-boundary-fallback"),
    ).not.toBeInTheDocument();
  });
});
