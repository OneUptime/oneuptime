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
  within,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The OneUptime Health pages in the Admin Dashboard, per edition.
 *
 * Every page keeps its module (App.tsx and the route wiring never change) and
 * its layout. What differs:
 *   - Enterprise content (live datastore health, queues, telemetry, the
 *     query console, ClickHouse cluster health, the live overview) comes
 *     from the enterprise plugin, or an upsell on the Community Edition -
 *     decided from the edition the server runs (env.js), never from a
 *     per-page flag;
 *   - ClickHouse capacity and its settings, ClickHouse's mutations and
 *     merges (#12791), PostgreSQL's lock waits and why jobs failed
 *     (#12785), the Health log, the diagnostic logs (#12830),
 *     migrations and the support bundle render on every edition;
 *   - the landing page is useful on the Community Edition (what needs
 *     attention, capacity), with a quiet line about the Enterprise Edition at
 *     its end, not an upsell; it repeats none of the side menu (#12795);
 *   - what needs attention is handed to the cards under it: the Enterprise
 *     overview's tiles take their colour from it, and the visitor-address
 *     card steps aside while its finding is listed.
 *
 * Billing and the edition are pinned in every test.
 */

let billingEnabledForTest: boolean = false;
let enterpriseEditionForTest: boolean = false;

jest.mock("../../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mocked: Record<string, unknown> = { ...actual };

  Object.defineProperty(mocked, "BILLING_ENABLED", {
    get: (): boolean => {
      return billingEnabledForTest;
    },
  });

  Object.defineProperty(mocked, "IS_ENTERPRISE_EDITION", {
    get: (): boolean => {
      return enterpriseEditionForTest;
    },
  });

  return mocked;
});

// The plugin door reads this object; each test puts in what its build ships.
jest.mock("@oneuptime/ee-admin-dashboard", () => {
  return { __esModule: true, default: {} };
});

jest.mock("../../../UI/Components/Page/Page", () => {
  const react: typeof import("react") = jest.requireActual(
    "react",
  ) as typeof import("react");

  return {
    __esModule: true,
    default: (props: {
      title: string;
      children: ReactElement | Array<ReactElement>;
    }): ReactElement => {
      return react.createElement(
        "main",
        { "data-testid": "page", "data-title": props.title },
        props.children,
      );
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: jest.fn(),
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof Error ? err.message : String(err);
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ClickhouseCapacity",
  () => {
    const react: typeof import("react") = jest.requireActual(
      "react",
    ) as typeof import("react");

    return {
      __esModule: true,
      default: (): ReactElement => {
        return react.createElement("div", {
          "data-testid": "clickhouse-capacity",
        });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ClickhouseMutations",
  () => {
    const react: typeof import("react") = jest.requireActual(
      "react",
    ) as typeof import("react");

    return {
      __esModule: true,
      default: (): ReactElement => {
        return react.createElement("div", {
          "data-testid": "clickhouse-mutations-card",
        });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/PostgresLockWaits",
  () => {
    const react: typeof import("react") = jest.requireActual(
      "react",
    ) as typeof import("react");

    return {
      __esModule: true,
      default: (): ReactElement => {
        return react.createElement("div", {
          "data-testid": "postgres-lock-waits-card",
        });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/QueueFailures",
  () => {
    const react: typeof import("react") = jest.requireActual(
      "react",
    ) as typeof import("react");

    return {
      __esModule: true,
      default: (): ReactElement => {
        return react.createElement("div", {
          "data-testid": "queue-failures-card",
        });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ClickhouseCapacitySettings",
  () => {
    const react: typeof import("react") = jest.requireActual(
      "react",
    ) as typeof import("react");

    return {
      __esModule: true,
      default: (): ReactElement => {
        return react.createElement("div", {
          "data-testid": "clickhouse-capacity-settings",
        });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstanceHealthLogs",
  () => {
    const react: typeof import("react") = jest.requireActual(
      "react",
    ) as typeof import("react");

    return {
      __esModule: true,
      default: (): ReactElement => {
        return react.createElement("div", {
          "data-testid": "instance-health-logs",
        });
      },
    };
  },
);

import HealthLanding from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Index";
import HealthQueues from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Queues";
import HealthPostgres from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Postgres";
import HealthRedis from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Redis";
import HealthLogs from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Logs";
import HealthTelemetry from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Telemetry";
import HealthQueryConsole, {
  QUERY_CONSOLE_NOT_ON_CLOUD_NOTICE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/QueryConsole";
import HealthClickhouse from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Clickhouse";
import HealthInstanceLogs from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstanceLogs";
import HealthPage from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/HealthPage";
import {
  ENTERPRISE_HEALTH_NOTE_DESCRIPTION,
  EVERY_EDITION_HEALTH_NOTE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/EnterpriseHealthUpgrade";
import { isVisitorAddressesCardShown } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/CommunityHealthOverview";
import {
  InstallationHealthFindingsState,
  useInstallationHealthFindings,
} from "../../../../App/FeatureSet/AdminDashboard/src/Utils/InstallationHealthFindings";
import {
  VISITOR_ADDRESSES_API_ROUTE,
  VISITOR_ADDRESSES_COPY,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/VisitorAddressesSummary";
import { INSTALLATION_HEALTH_API_ROUTE } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import InstallationHealthUtil, {
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { APIRequestOptions } from "../../../Utils/API";
import {
  formatBytes,
  summarizeClickhouseCapacity,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ClickhouseCapacitySummary";
import {
  AdminDashboardEnterprisePluginKey,
  AdminDashboardEnterprisePlugins,
  EnterprisePluginComponent,
} from "../../../../App/FeatureSet/AdminDashboard/src/Enterprise/EnterprisePlugins";
import { getAdminDashboardPlugins } from "../../../../App/FeatureSet/AdminDashboard/src/Enterprise/Plugins";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import API from "../../../UI/Utils/API/API";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";

/*
 * The mocked plugin module, reached through the door the shells use (core
 * never imports the plugin specifier itself).
 */
const plugins: AdminDashboardEnterprisePlugins = getAdminDashboardPlugins();

const makePlugin: (testId: string) => EnterprisePluginComponent = (
  testId: string,
): EnterprisePluginComponent => {
  const Plugin: FunctionComponent = (): ReactElement => {
    return <div data-testid={testId} />;
  };

  return Plugin;
};

/*
 * The admin plugin keys that hold a page. LicenseDetails does not: it is the
 * edition dialog's license details, with props of its own. Nor do the
 * settings keys: SettingsPages is a list of pages with their paths, and
 * SettingsSideMenuItems / SettingsNotificationSideMenuItems draw menu
 * entries.
 */
type PagePluginKey = Exclude<
  AdminDashboardEnterprisePluginKey,
  | "LicenseDetails"
  | "SettingsPages"
  | "SettingsSideMenuItems"
  | "SettingsAuthSideMenuItems"
  | "SettingsNotificationSideMenuItems"
  | "SettingsServerSideMenuItems"
>;

const installPlugin: (key: PagePluginKey) => string = (
  key: PagePluginKey,
): string => {
  const testId: string = `plugin-${key}`;
  plugins[key] = makePlugin(testId);
  return testId;
};

// API.get as the pages call it: each endpoint answers with its own JSON.
type ApiGet = (
  ...args: Parameters<typeof API.get>
) => ReturnType<typeof API.get>;

const apiGet: jest.MockedFunction<ApiGet> = jest.mocked(API.get);

interface GatedPage {
  label: string;
  Page: FunctionComponent;
  pluginKey: PagePluginKey;
  featureName: string;
}

const GATED_PAGES: Array<GatedPage> = [
  {
    label: "Background Queues",
    Page: HealthQueues,
    pluginKey: "HealthQueues",
    featureName: "Background queue health",
  },
  {
    label: "PostgreSQL",
    Page: HealthPostgres,
    pluginKey: "HealthPostgres",
    featureName: "PostgreSQL cluster health",
  },
  {
    label: "Valkey",
    Page: HealthRedis,
    pluginKey: "HealthRedis",
    featureName: "Valkey health",
  },
  {
    label: "Telemetry",
    Page: HealthTelemetry,
    pluginKey: "HealthTelemetry",
    featureName: "Telemetry ingestion",
  },
  {
    label: "Query Console",
    Page: HealthQueryConsole,
    pluginKey: "HealthQueryConsole",
    featureName: "Query console",
  },
];

const CAPACITY: JSONObject = {
  connected: true,
  dataSizeInBytes: 5 * 1024 * 1024 * 1024,
  diskTotalInBytes: 300,
  diskFreeInBytes: 150,
  diskByNode: [
    {
      shardNum: 1,
      host: "ch-1",
      diskName: "default",
      totalInBytes: 100,
      freeInBytes: 60,
    },
    {
      shardNum: 2,
      host: "ch-2",
      diskName: "default",
      totalInBytes: 200,
      freeInBytes: 20,
    },
  ],
};

// What GET /admin/health/job-failures answers when no job failed (#12932).
const NO_FAILED_JOBS: JSONObject = {
  isChecked: true,
  checkedAt: "2026-12-04T12:40:30.000Z",
  jobs: [],
};

const isJobFailuresRequest: (request: {
  url: { toString: () => string };
}) => boolean = (request: { url: { toString: () => string } }): boolean => {
  return new URL(String(request.url)).pathname.endsWith(
    "/admin/health/job-failures",
  );
};

beforeEach(() => {
  billingEnabledForTest = false;
  enterpriseEditionForTest = false;

  for (const key of Object.keys(plugins)) {
    delete (plugins as Record<string, unknown>)[key];
  }

  apiGet.mockReset();
  apiGet.mockImplementation(
    async (request: APIRequestOptions): Promise<HTTPResponse<JSONObject>> => {
      // No background job failed in the last hour (#12932).
      if (isJobFailuresRequest(request)) {
        return new HTTPResponse<JSONObject>(200, NO_FAILED_JOBS, {});
      }

      return new HTTPResponse<JSONObject>(200, CAPACITY, {});
    },
  );
});

afterEach(() => {
  cleanup();
});

describe("the Health layout has no edition gate of its own", () => {
  test.each([false, true])(
    "renders its content on either edition (Enterprise=%s)",
    (isEnterprise: boolean) => {
      enterpriseEditionForTest = isEnterprise;

      render(
        <HealthPage
          title="Migrations"
          currentRoute={RouteMap[PageMap.HEALTH_MIGRATIONS] as Route}
        >
          <div data-testid="content" />
        </HealthPage>,
      );

      expect(screen.getByTestId("page")).toHaveAttribute(
        "data-title",
        "Migrations",
      );
      expect(screen.getByTestId("content")).toBeInTheDocument();
      expect(
        screen.queryByText("Learn about Enterprise Edition"),
      ).not.toBeInTheDocument();
    },
  );
});

describe.each(GATED_PAGES)("Health > $label", (page: GatedPage) => {
  test("the Community Edition shows the upsell with the Community tools note, and never the plugin", () => {
    enterpriseEditionForTest = false;
    const testId: string = installPlugin(page.pluginKey);

    render(<page.Page />);

    expect(
      screen.getByRole("heading", { name: page.featureName }),
    ).toBeInTheDocument();
    expect(screen.getByText(EVERY_EDITION_HEALTH_NOTE)).toBeInTheDocument();
    expect(screen.queryByTestId(testId)).not.toBeInTheDocument();
    expect(screen.getByTestId("page")).toHaveAttribute(
      "data-title",
      page.label,
    );
  });

  test("the Enterprise Edition renders the plugin inside the Health layout", async () => {
    enterpriseEditionForTest = true;
    const testId: string = installPlugin(page.pluginKey);

    render(<page.Page />);

    expect(await screen.findByTestId(testId)).toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { name: page.featureName }),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("page")).toHaveAttribute(
      "data-title",
      page.label,
    );
  });

  test("an Enterprise env.js with a Community bundle (no plugin) shows the upsell", () => {
    enterpriseEditionForTest = true;

    render(<page.Page />);

    expect(
      screen.getByRole("heading", { name: page.featureName }),
    ).toBeInTheDocument();
  });
});

/*
 * The lock-wait and backlog findings send the admin to these pages on
 * every edition (#12785): each draws what they need above the
 * Enterprise Edition's dashboard, or the upsell in its place. The Valkey
 * page draws nothing of its own, so no finding links it on the
 * Community Edition (FindingLink).
 */
describe.each([
  {
    label: "PostgreSQL",
    Page: HealthPostgres,
    pluginKey: "HealthPostgres" as PagePluginKey,
    card: "postgres-lock-waits-card",
    featureName: "PostgreSQL cluster health",
  },
  {
    label: "Background Queues",
    Page: HealthQueues,
    pluginKey: "HealthQueues" as PagePluginKey,
    card: "queue-failures-card",
    featureName: "Background queue health",
  },
])(
  "Health > $label on every edition",
  (page: {
    label: string;
    Page: FunctionComponent;
    pluginKey: PagePluginKey;
    card: string;
    featureName: string;
  }) => {
    test("the Community Edition draws its card above the upsell", () => {
      enterpriseEditionForTest = false;
      installPlugin(page.pluginKey);

      render(<page.Page />);

      const card: HTMLElement = screen.getByTestId(page.card);
      const upsell: HTMLElement = screen.getByRole("heading", {
        name: page.featureName,
      });

      expect(
        card.compareDocumentPosition(upsell) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    });

    test("the Enterprise Edition draws its card above the dashboard", async () => {
      enterpriseEditionForTest = true;
      const testId: string = installPlugin(page.pluginKey);

      render(<page.Page />);

      const dashboard: HTMLElement = await screen.findByTestId(testId);

      expect(
        screen.getByTestId(page.card).compareDocumentPosition(dashboard) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    });
  },
);

describe("Health > Valkey", () => {
  test("draws the dashboard or its upsell, and no card of its own", () => {
    enterpriseEditionForTest = false;

    render(<HealthRedis />);

    expect(
      screen.getByRole("heading", { name: "Valkey health" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("postgres-lock-waits-card"),
    ).not.toBeInTheDocument();
    expect(screen.queryByTestId("queue-failures-card")).not.toBeInTheDocument();
  });
});

describe("Health > Query Console on OneUptime Cloud", () => {
  test("says the console is not offered on Cloud, and never renders it", () => {
    billingEnabledForTest = true;
    enterpriseEditionForTest = true;
    const testId: string = installPlugin("HealthQueryConsole");

    render(<HealthQueryConsole />);

    expect(
      screen.getByText(QUERY_CONSOLE_NOT_ON_CLOUD_NOTICE),
    ).toBeInTheDocument();
    expect(screen.queryByTestId(testId)).not.toBeInTheDocument();
    expect(
      screen.queryByText("Learn about Enterprise Edition"),
    ).not.toBeInTheDocument();
  });

  test("other Enterprise pages still render on Cloud", async () => {
    billingEnabledForTest = true;
    enterpriseEditionForTest = true;
    const testId: string = installPlugin("HealthPostgres");

    render(<HealthPostgres />);

    expect(await screen.findByTestId(testId)).toBeInTheDocument();
  });
});

describe("Health > ClickHouse", () => {
  test("the Community Edition gets capacity, the mutations and merges, and the settings, with the cluster section as an upsell", () => {
    enterpriseEditionForTest = false;
    const testId: string = installPlugin("HealthClickhouseCluster");

    render(<HealthClickhouse />);

    const capacity: HTMLElement = screen.getByTestId("clickhouse-capacity");
    // The mutation and insert findings send the admin here (#12791).
    const mutations: HTMLElement = screen.getByTestId(
      "clickhouse-mutations-card",
    );

    expect(
      capacity.compareDocumentPosition(mutations) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      screen.getByTestId("clickhouse-capacity-settings"),
    ).toBeInTheDocument();
    expect(screen.getByText("ClickHouse cluster health")).toBeInTheDocument();
    expect(screen.queryByTestId(testId)).not.toBeInTheDocument();
    // The page itself shows the Community tools, so no side-menu reminder.
    expect(
      screen.queryByText(EVERY_EDITION_HEALTH_NOTE),
    ).not.toBeInTheDocument();
  });

  test("the Enterprise Edition gets capacity, the mutations and merges, the cluster plugin and the settings, in that order", async () => {
    enterpriseEditionForTest = true;
    const testId: string = installPlugin("HealthClickhouseCluster");

    render(<HealthClickhouse />);

    const cluster: HTMLElement = await screen.findByTestId(testId);
    const capacity: HTMLElement = screen.getByTestId("clickhouse-capacity");
    const mutations: HTMLElement = screen.getByTestId(
      "clickhouse-mutations-card",
    );
    const settings: HTMLElement = screen.getByTestId(
      "clickhouse-capacity-settings",
    );

    expect(
      capacity.compareDocumentPosition(mutations) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      mutations.compareDocumentPosition(cluster) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      cluster.compareDocumentPosition(settings) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      screen.queryByText("ClickHouse cluster health"),
    ).not.toBeInTheDocument();
  });
});

describe("Health > Health log", () => {
  test.each([false, true])(
    "renders the instance log on either edition (Enterprise=%s)",
    (isEnterprise: boolean) => {
      enterpriseEditionForTest = isEnterprise;

      render(<HealthInstanceLogs />);

      // Named as its card is: not the server's own logs (#12795).
      expect(screen.getByTestId("page")).toHaveAttribute(
        "data-title",
        "Health log",
      );
      expect(screen.getByTestId("instance-health-logs")).toBeInTheDocument();
      expect(
        screen.queryByText("Learn about Enterprise Edition"),
      ).not.toBeInTheDocument();
    },
  );
});

/*
 * The recent log lines of this instance and its datastores are every
 * edition's (#12830): the support bundle, which every edition downloads,
 * carries the same. The page draws them itself, never a plugin or an upsell.
 */
describe("Health > Diagnostic Logs", () => {
  const LOGS: JSONObject = {
    application: {
      note: "This app instance's own recent log lines.",
      entries: [
        {
          time: "2026-11-10T09:30:00.000Z",
          level: "error",
          message: "Could not reach the mail server",
        },
      ],
    },
    clickhouse: {},
    postgres: {},
    redis: {},
    containerLogsNote: "Container output is not reachable from the app.",
  };

  test.each([false, true])(
    "loads this instance's recent log lines on either edition, in tabs for each source (Enterprise=%s)",
    async (isEnterprise: boolean) => {
      enterpriseEditionForTest = isEnterprise;
      apiGet.mockImplementation(
        async (data: APIRequestOptions): Promise<HTTPResponse<JSONObject>> => {
          const url: string = String(data.url);

          return new HTTPResponse<JSONObject>(
            200,
            url.includes("/admin/health/logs") ? LOGS : CAPACITY,
            {},
          );
        },
      );

      render(<HealthLogs />);

      expect(screen.getByTestId("page")).toHaveAttribute(
        "data-title",
        "Diagnostic Logs",
      );
      expect(
        screen.queryByText("Learn about Enterprise Edition"),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByText(EVERY_EDITION_HEALTH_NOTE),
      ).not.toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Load logs" }));

      expect(
        await screen.findByText("Could not reach the mail server"),
      ).toBeInTheDocument();

      for (const tab of ["Application", "ClickHouse", "Postgres", "Valkey"]) {
        expect(screen.getByRole("button", { name: tab })).toBeInTheDocument();
      }
    },
  );
});

describe("Health > Overview (the landing page)", () => {
  const expectCommunitySections: () => Promise<void> =
    async (): Promise<void> => {
      expect(
        await screen.findByText(
          "Fullest of 2 disks · Shard 2 · ch-2 · default",
        ),
      ).toBeInTheDocument();

      // The side menu is the way to every other page: no grid of them here.
      expect(
        screen.queryByText("Available on every edition"),
      ).not.toBeInTheDocument();

      for (const page of [
        PageMap.HEALTH_CAPACITY,
        // The processes (#12763) and the versions (#12772): the side menu's too.
        PageMap.HEALTH_PROCESSES,
        PageMap.HEALTH_VERSIONS,
        // Each scheduled job's last run (#12929): the side menu's too.
        PageMap.HEALTH_SCHEDULED_JOBS,
        // How every project's notifications went (#12948): the side menu's too.
        PageMap.HEALTH_DELIVERY,
        PageMap.HEALTH_INSTANCE_LOGS,
        PageMap.HEALTH_PROBES,
        // Every global probe and global Runner (#12966): the side menu's too.
        PageMap.HEALTH_FLEET,
        // Network & domains (#12982): the side menu's too.
        PageMap.HEALTH_NETWORK,
        PageMap.HEALTH_MIGRATIONS,
        PageMap.HEALTH_SUPPORT_BUNDLE,
      ]) {
        const href: string = (RouteMap[page] as Route).toString();

        expect({
          href,
          linked: document.querySelector(`a[href="${href}"]`) !== null,
        }).toEqual({ href, linked: false });
      }
    };

  test("the Community Edition shows ClickHouse capacity, then one quiet line about the Enterprise Edition", async () => {
    enterpriseEditionForTest = false;
    const testId: string = installPlugin("HealthOverview");

    render(<HealthLanding />);

    const note: HTMLElement = screen.getByTestId("enterprise-health-note");

    expect(note).toHaveTextContent(ENTERPRISE_HEALTH_NOTE_DESCRIPTION);
    // A line with a link, not a card with a button.
    expect(within(note).queryByRole("button")).not.toBeInTheDocument();
    expect(
      within(note).getByRole("link", {
        name: "Learn about Enterprise Edition",
      }),
    ).toHaveAttribute("target", "_blank");
    expect(screen.queryByText("Live instance health")).not.toBeInTheDocument();
    expect(screen.queryByText("Live component health")).not.toBeInTheDocument();
    expect(screen.queryByTestId(testId)).not.toBeInTheDocument();

    await expectCommunitySections();

    // At the end of the page, under ClickHouse capacity.
    expect(
      screen
        .getByText("Fullest of 2 disks · Shard 2 · ch-2 · default")
        .compareDocumentPosition(note) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("the Enterprise Edition shows its live overview above the same Community sections", async () => {
    enterpriseEditionForTest = true;
    const testId: string = installPlugin("HealthOverview");

    render(<HealthLanding />);

    const overview: HTMLElement = await screen.findByTestId(testId);
    await expectCommunitySections();

    expect(
      overview.compareDocumentPosition(
        screen.getByText("Fullest of 2 disks · Shard 2 · ch-2 · default"),
      ) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      screen.queryByTestId("enterprise-health-note"),
    ).not.toBeInTheDocument();
  });

  test("asks only the every-edition endpoints on the Community Edition", async () => {
    render(<HealthLanding />);

    await screen.findByTestId("enterprise-health-note");
    await waitFor(() => {
      expect(apiGet).toHaveBeenCalledTimes(7);
    });

    /*
     * What needs attention (#6826) and the Workers' record of it (#12786),
     * ClickHouse capacity, downtime and lost telemetry (#12761), where people
     * sign in from, what the last Network check found (#12778) - never
     * a new one: only its button runs one - and the background jobs that
     * failed (#12932).
     */
    const routes: Array<string> = apiGet.mock.calls
      .map((call: Array<unknown>): string => {
        const pathname: string = new URL(
          String((call[0] as { url: { toString: () => string } }).url),
        ).pathname;

        return pathname.slice(pathname.indexOf("/admin/health/"));
      })
      .sort();

    expect(routes).toEqual([
      "/admin/health/clickhouse-capacity",
      "/admin/health/doctor",
      "/admin/health/findings-history",
      "/admin/health/job-failures",
      "/admin/health/network",
      "/admin/health/receiving",
      "/admin/health/visitor-addresses",
    ]);
  });

  test("shows the capacity endpoint's error instead of numbers", async () => {
    apiGet.mockImplementation(
      async (request: APIRequestOptions): Promise<HTTPResponse<JSONObject>> => {
        /*
         * The background jobs that failed (#12932) are read: a card that
         * failed its read would say the same error, below the capacity's.
         */
        if (isJobFailuresRequest(request)) {
          return new HTTPResponse<JSONObject>(200, NO_FAILED_JOBS, {});
        }

        throw new Error("ClickHouse capacity is unavailable");
      },
    );

    render(<HealthLanding />);

    /*
     * The capacity card says it - and so do What needs attention above it
     * and Downtime and lost telemetry below it, whose reads failed the same
     * way and say the server's answer too.
     */
    const shown: Array<HTMLElement> = await screen.findAllByText(
      "ClickHouse capacity is unavailable",
    );
    const whatNeedsAttention: HTMLElement = await screen.findByTestId(
      "installation-health",
    );
    const downtime: HTMLElement =
      await screen.findByTestId("receiving-history");

    expect(
      shown.filter((element: HTMLElement): boolean => {
        return (
          !whatNeedsAttention.contains(element) && !downtime.contains(element)
        );
      }),
    ).toHaveLength(1);
  });

  test("says when ClickHouse cannot be reached", async () => {
    apiGet.mockImplementation(async (): Promise<HTTPResponse<JSONObject>> => {
      return new HTTPResponse<JSONObject>(200, { connected: false }, {});
    });

    render(<HealthLanding />);

    expect(
      await screen.findByText((content: string): boolean => {
        return content.includes("ClickHouse is not reachable");
      }),
    ).toBeInTheDocument();
    expect(screen.queryByText(/Fullest of/)).not.toBeInTheDocument();
  });
});

describe("summarizeClickhouseCapacity", () => {
  test("names the fullest disk, not the average", () => {
    expect(summarizeClickhouseCapacity(CAPACITY)).toEqual({
      connected: true,
      dataSizeInBytes: 5 * 1024 * 1024 * 1024,
      fullestDisk: {
        label: "Shard 2 · ch-2 · default",
        usedInBytes: 180,
        totalInBytes: 200,
        percent: 90,
      },
      diskCount: 2,
    });
  });

  test("falls back to the aggregate totals when no node reports", () => {
    expect(
      summarizeClickhouseCapacity({
        connected: true,
        diskTotalInBytes: 400,
        diskFreeInBytes: 100,
        diskByNode: [],
      }).fullestDisk,
    ).toEqual({
      label: "ClickHouse disk",
      usedInBytes: 300,
      totalInBytes: 400,
      percent: 75,
    });
  });

  test("skips nodes it cannot read, and a zero-sized disk", () => {
    const summary: ReturnType<typeof summarizeClickhouseCapacity> =
      summarizeClickhouseCapacity({
        connected: true,
        diskByNode: [
          { host: "broken", totalInBytes: null, freeInBytes: 1 },
          { host: "empty", totalInBytes: 0, freeInBytes: 0 },
          { host: "ok", totalInBytes: "1000", freeInBytes: "250" },
        ],
      });

    expect(summary.diskCount).toBe(1);
    expect(summary.fullestDisk?.label).toBe("ok");
    expect(summary.fullestDisk?.percent).toBe(75);
  });

  test("reports nothing it does not know", () => {
    expect(summarizeClickhouseCapacity(null)).toEqual({
      connected: false,
      dataSizeInBytes: null,
      fullestDisk: null,
      diskCount: 0,
    });
  });

  test("formatBytes", () => {
    expect(formatBytes(null)).toBe("—");
    expect(formatBytes(0)).toBe("0\u00A0B");
    expect(formatBytes(1536)).toBe("1.5\u00A0KB");
    expect(formatBytes(5 * 1024 * 1024 * 1024)).toBe("5.0\u00A0GB");
    expect(formatBytes(20 * 1024 * 1024 * 1024)).toBe("20\u00A0GB");
  });
});

/*
 * What needs attention, handed to the cards under it on the landing page
 * (#12795), so the page says one thing.
 */
describe("the landing page's findings", () => {
  // A doctor's answer that lists a shared visitor address.
  const sharedAddressAnswer: () => JSONObject = (): JSONObject => {
    return JSON.parse(
      JSON.stringify(
        InstallationHealthUtil.getAnswer({
          facts: {
            isPostgresConnected: true,
            isClickhouseConnected: true,
            isValkeyConnected: true,
            migrations: { pending: 0, failure: null },
            clickhouseDisks: [],
            queues: [],
            version: {
              current: "16.0.0",
              latest: "16.0.0",
              isUpdateAvailable: false,
              isUpdateCheckDisabled: false,
            },
            serverSetup: null,
            sharedVisitorAddresses: [{ address: "10.0.0.5", people: 4 }],
          },
          addressProof: null,
          checkedAt: "2026-11-10T09:30:00.000Z",
        }),
      ),
    ) as JSONObject;
  };

  const answerRoutes: (doctor: JSONObject | null) => void = (
    doctor: JSONObject | null,
  ): void => {
    apiGet.mockImplementation(
      async (data: APIRequestOptions): Promise<HTTPResponse<JSONObject>> => {
        const url: string = String(data.url);

        if (doctor && url.includes(INSTALLATION_HEALTH_API_ROUTE)) {
          return new HTTPResponse<JSONObject>(200, doctor, {});
        }

        /*
         * The landing page reads the background jobs that failed too
         * (#12932): none did, so its card stays out of what is read here.
         */
        if (isJobFailuresRequest(data)) {
          return new HTTPResponse<JSONObject>(200, NO_FAILED_JOBS, {});
        }

        if (url.includes(VISITOR_ADDRESSES_API_ROUTE)) {
          return new HTTPResponse<JSONObject>(
            200,
            {
              checked: true,
              addresses: [{ address: "10.0.0.5", people: 4 }],
              addressCount: 1,
            },
            {},
          );
        }

        return new HTTPResponse<JSONObject>(200, CAPACITY, {});
      },
    );
  };

  test("the visitor-address card steps aside while What needs attention lists the same, whose row says it", async () => {
    answerRoutes(sharedAddressAnswer());

    render(<HealthLanding />);

    const row: HTMLElement = await screen.findByTestId(
      `installation-health-${InstallationHealthFindingId.SharedVisitorAddresses}`,
    );

    expect(
      await within(row).findByTestId("visitor-addresses-in-finding"),
    ).toHaveTextContent("10.0.0.5");
    expect(screen.getAllByTestId("visitor-addresses")).toHaveLength(1);
    expect(screen.queryByText(VISITOR_ADDRESSES_COPY.title)).toBeNull();
  });

  test("when What needs attention could not be read, the card says it", async () => {
    answerRoutes(null);

    render(<HealthLanding />);

    expect(
      await screen.findByText(VISITOR_ADDRESSES_COPY.title),
    ).toBeInTheDocument();
  });

  test("the card waits for the findings, and shows outside the landing page", () => {
    expect(isVisitorAddressesCardShown({ kind: "loading" })).toBe(false);
    expect(isVisitorAddressesCardShown({ kind: "failed" })).toBe(true);
    expect(isVisitorAddressesCardShown({ kind: "answer", findings: [] })).toBe(
      true,
    );
    expect(isVisitorAddressesCardShown(null)).toBe(true);
  });

  test("the Enterprise overview is handed what was found", async () => {
    enterpriseEditionForTest = true;

    const Plugin: FunctionComponent = (): ReactElement => {
      const state: InstallationHealthFindingsState | null =
        useInstallationHealthFindings();

      return (
        <div data-testid="handed">
          {state && state.kind === "answer"
            ? state.findings
                .map((finding: { id: string }): string => {
                  return finding.id;
                })
                .join(",")
            : state?.kind || "nothing"}
        </div>
      );
    };

    plugins.HealthOverview = Plugin;
    answerRoutes(sharedAddressAnswer());

    render(<HealthLanding />);

    await waitFor(() => {
      expect(screen.getByTestId("handed")).toHaveTextContent(
        InstallationHealthFindingId.SharedVisitorAddresses,
      );
    });
  });
});
