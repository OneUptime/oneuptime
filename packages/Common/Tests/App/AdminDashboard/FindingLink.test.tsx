import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import fs from "fs";
import path from "path";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * A FINDING'S TITLE NEVER OPENS A PAGE THAT DRAWS ONLY AN UPSELL FOR IT
 * (#12785).
 *
 * The PostgreSQL, Valkey and Background Queues pages draw the Enterprise
 * Edition's live dashboards, and an upsell in their place on the Community
 * Edition. Every PostgreSQL and Valkey finding, and the backlog, linked
 * its title there: on the Community Edition the click that should explain
 * it offered a license. There a title links one of these pages only for
 * the findings the page draws on every edition (the lock waits, why jobs
 * failed); every other title is no link. Where the Enterprise Edition's
 * dashboard is drawn, every title links its page, as it did.
 *
 * The edition is pinned in every test, and the plugins are what each
 * test's build ships.
 */

let enterpriseEditionForTest: boolean = false;

jest.mock("../../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mocked: Record<string, unknown> = { ...actual };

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

import {
  ENTERPRISE_HEALTH_PAGES,
  EnterpriseHealthPage,
  EnterpriseHealthPagePlugin,
  getFindingLinkPath,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/FindingLink";
import { FindingRow } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import { AdminDashboardEnterprisePlugins } from "../../../../App/FeatureSet/AdminDashboard/src/Enterprise/EnterprisePlugins";
import { getAdminDashboardPlugins } from "../../../../App/FeatureSet/AdminDashboard/src/Enterprise/Plugins";
import {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";

const EN_LOCALE: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales/en.json",
);

const plugins: AdminDashboardEnterprisePlugins = getAdminDashboardPlugins();

const Dashboard: FunctionComponent = (): ReactElement => {
  return <div />;
};

const shipEveryDashboard: () => void = (): void => {
  for (const page of ENTERPRISE_HEALTH_PAGES) {
    plugins[page.plugin] = Dashboard;
  }
};

const COMMUNITY: (
  plugin: EnterpriseHealthPagePlugin,
) => boolean = (): boolean => {
  return false;
};

const ENTERPRISE: (
  plugin: EnterpriseHealthPagePlugin,
) => boolean = (): boolean => {
  return true;
};

const DASHBOARD_PATHS: ReadonlyArray<string> = [
  INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
  INSTALLATION_HEALTH_ADMIN_PATHS.redis,
  INSTALLATION_HEALTH_ADMIN_PATHS.queues,
];

const linkOf: (
  id: string,
  adminPath: string | null,
  isPluginShown: (plugin: EnterpriseHealthPagePlugin) => boolean,
) => string | null = (
  id: string,
  adminPath: string | null,
  isPluginShown: (plugin: EnterpriseHealthPagePlugin) => boolean,
): string | null => {
  return getFindingLinkPath({
    finding: { id, adminPath },
    isPluginShown,
  });
};

const findingOf: (
  id: InstallationHealthFindingId,
  adminPath: string,
) => InstallationHealthFinding = (
  id: InstallationHealthFindingId,
  adminPath: string,
): InstallationHealthFinding => {
  const words: { title: string; words: string; fix: string } =
    INSTALLATION_HEALTH_WORDS[id];

  return {
    id,
    level: InstallationHealthLevel.Warn,
    title: words.title,
    words: words.words,
    fix: words.fix,
    values: { count: "3", active: "90", max: "100", percent: "90" },
    adminPath,
    guidePath: null,
  } as unknown as InstallationHealthFinding;
};

async function english(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(fs.readFileSync(EN_LOCALE, "utf8")) as Record<
          string,
          unknown
        >,
      },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

async function renderRow(finding: InstallationHealthFinding): Promise<void> {
  const instance: i18n = await english();

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>
        <ul>
          <FindingRow finding={finding} />
        </ul>
      </MemoryRouter>
    </I18nextProvider>,
  );
}

const titleOf: (finding: InstallationHealthFinding) => HTMLElement = (
  finding: InstallationHealthFinding,
): HTMLElement => {
  return within(
    screen.getByTestId(`installation-health-${finding.id}`),
  ).getByTestId("installation-health-finding-title");
};

beforeEach(() => {
  enterpriseEditionForTest = false;

  for (const key of Object.keys(plugins)) {
    delete (plugins as Record<string, unknown>)[key];
  }
});

afterEach(() => {
  cleanup();
});

describe("the page a finding's title links", () => {
  test("on the Community Edition, a dashboard's page only for the findings it draws there", () => {
    expect(
      linkOf(
        InstallationHealthFindingId.PostgresBlockedQueries,
        INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
        COMMUNITY,
      ),
    ).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.postgres);
    expect(
      linkOf(
        "telemetry-lost-scrub-rules-unreadable",
        INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
        COMMUNITY,
      ),
    ).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.postgres);
    expect(
      linkOf(
        `${InstallationHealthFindingId.QueueBacklog}-Telemetry`,
        INSTALLATION_HEALTH_ADMIN_PATHS.queues,
        COMMUNITY,
      ),
    ).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.queues);
    expect(
      linkOf(
        "telemetry-lost-body-expired",
        INSTALLATION_HEALTH_ADMIN_PATHS.queues,
        COMMUNITY,
      ),
    ).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.queues);

    // The page draws only the upsell for these.
    expect(
      linkOf(
        InstallationHealthFindingId.PostgresConnections,
        INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
        COMMUNITY,
      ),
    ).toBe(null);
    expect(
      linkOf(
        InstallationHealthFindingId.ValkeyMemory,
        INSTALLATION_HEALTH_ADMIN_PATHS.redis,
        COMMUNITY,
      ),
    ).toBe(null);
    expect(
      linkOf(
        InstallationHealthFindingId.NoQueueWorkers,
        INSTALLATION_HEALTH_ADMIN_PATHS.queues,
        COMMUNITY,
      ),
    ).toBe(null);
    // "queue-backlog-<queue>" is of its kind; "queue-backlogs" is not.
    expect(
      linkOf(
        `${InstallationHealthFindingId.QueueBacklog}s`,
        INSTALLATION_HEALTH_ADMIN_PATHS.queues,
        COMMUNITY,
      ),
    ).toBe(null);
  });

  test("on the Community Edition, no catalogue finding links a dashboard's page that draws nothing about it", () => {
    for (const id of Object.values(InstallationHealthFindingId)) {
      for (const adminPath of DASHBOARD_PATHS) {
        const page: EnterpriseHealthPage = ENTERPRISE_HEALTH_PAGES.find(
          (candidate: EnterpriseHealthPage): boolean => {
            return candidate.path === adminPath;
          },
        ) as EnterpriseHealthPage;

        expect({
          id,
          adminPath,
          link: linkOf(id, adminPath, COMMUNITY),
        }).toEqual({
          id,
          adminPath,
          link: page.drawnOnEveryEdition.includes(id) ? adminPath : null,
        });
      }
    }
  });

  test("where the Enterprise Edition's dashboard is drawn, every finding links its page, as it did", () => {
    for (const id of Object.values(InstallationHealthFindingId)) {
      for (const adminPath of DASHBOARD_PATHS) {
        expect(linkOf(id, adminPath, ENTERPRISE)).toBe(adminPath);
      }
    }
  });

  test("any other page is linked on every edition, and a finding without one links none", () => {
    expect(
      linkOf(
        InstallationHealthFindingId.ClickhouseDisk,
        INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
        COMMUNITY,
      ),
    ).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse);
    expect(
      linkOf(InstallationHealthFindingId.ClickhouseDisk, null, ENTERPRISE),
    ).toBe(null);
  });
});

describe("a finding's title in What needs attention", () => {
  const connections: InstallationHealthFinding = findingOf(
    InstallationHealthFindingId.PostgresConnections,
    INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
  );
  const lockWaits: InstallationHealthFinding = findingOf(
    InstallationHealthFindingId.PostgresBlockedQueries,
    INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
  );

  test("on the Community Edition, is no link where the page draws only an upsell for it", async () => {
    shipEveryDashboard();

    await renderRow(connections);

    expect(titleOf(connections)).toHaveTextContent("PostgreSQL connections");
    expect(within(titleOf(connections)).queryByRole("link")).toBeNull();
  });

  test("on the Community Edition, links the page that draws it: the lock waits", async () => {
    await renderRow(lockWaits);

    expect(
      within(titleOf(lockWaits)).getByRole("link", {
        name: "PostgreSQL lock waits",
      }),
    ).toHaveAttribute("href", INSTALLATION_HEALTH_ADMIN_PATHS.postgres);
    /*
     * Its fix says where on the page to read, and never to end a session
     * that runs a migration (#12780).
     */
    expect(
      screen.getByText(
        "Under Lock waits on the PostgreSQL page of OneUptime Health, find the query that holds the lock, and end it with the statement shown there, unless it is running a migration: never end a session that runs a migration, let it finish.",
      ),
    ).toBeInTheDocument();
  });

  test("on the Enterprise Edition, links the page of its dashboard", async () => {
    enterpriseEditionForTest = true;
    shipEveryDashboard();

    await renderRow(connections);

    expect(
      within(titleOf(connections)).getByRole("link", {
        name: "PostgreSQL connections",
      }),
    ).toHaveAttribute("href", INSTALLATION_HEALTH_ADMIN_PATHS.postgres);
  });

  test("an Enterprise env.js with a Community bundle (no plugin) draws the upsell, so links no page for it", async () => {
    enterpriseEditionForTest = true;

    await renderRow(connections);

    expect(within(titleOf(connections)).queryByRole("link")).toBeNull();
  });
});
