import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup, fireEvent } from "@testing-library/react";
import * as React from "react";

/*
 * Whether this install has billing on, pinned by the suite rather than read
 * from the environment: a project's admin menu grows a Billing section and
 * a Customer Support Access entry (in Advanced since #9216) with it, and CI and a bare `npx jest` disagree about the default.
 */
let billingEnabledForTest: boolean = false;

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

  return mocked;
});

/*
 * The Admin Dashboard titles its sections with react-i18next keys. English
 * resolves them from its locale; "another language" stands for any
 * translation, where the shared section cannot recognise a title by its
 * English words, so each menu has to say which of its sections fold.
 */
let mockLanguage: "English" | "another language" = "English";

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

  const english: (key: string) => string = (key: string): string => {
    let value: unknown = adminEnglish;

    for (const part of key.split(".")) {
      if (typeof value !== "object" || value === null) {
        return key;
      }

      value = (value as Record<string, unknown>)[part];
    }

    return typeof value === "string" ? value : key;
  };

  /*
   * The shared section looks its title up again for display, so a title
   * already in "another language" is passed back as it is.
   */
  return {
    useTranslation: () => {
      return {
        t: (key: string): string => {
          if (mockLanguage === "English" || key.startsWith("«")) {
            return mockLanguage === "English" ? english(key) : key;
          }

          return `«${english(key)}»`;
        },
      };
    },
  };
});

import AdminHealthSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu";
import AdminProjectSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Projects/View/SideMenu";
import AdminSettingsSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/SideMenu";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import {
  DESKTOP_WIDTH,
  MenuLink,
  activeLinkTitles,
  goTo,
  isExpanded,
  linksIn,
  renderMenu,
  sectionBody,
  sectionTitlesInOrder,
  sectionToggle,
  setViewportWidth,
} from "../Dashboard/SideMenuHarness";

/*
 * "Collapsing things in the side menu that are not used frequently ... for
 * every side menu across the project" (the maintainer). The Admin
 * Dashboard's menus follow the same rule as the Dashboard's: what the menu is
 * opened for stays open, and the rest folds down to its title and opens by
 * itself on its own pages.
 */

const PROJECT_MODEL_ID: ObjectID = new ObjectID(
  "0193c0de-6666-4aaa-8bbb-000000000006",
);

interface SectionState {
  title: string;
  expanded: boolean;
}

function sectionStates(): Array<SectionState> {
  return sectionTitlesInOrder().map((title: string): SectionState => {
    return { title, expanded: isExpanded(title) };
  });
}

function adminRoute(pageMapKey: string, modelId?: ObjectID): string {
  return RouteUtil.populateRouteParams(
    RouteMap[pageMapKey] as Route,
    modelId ? { modelId } : undefined,
  ).toString();
}

beforeEach(() => {
  billingEnabledForTest = false;
  mockLanguage = "English";
  setViewportWidth(DESKTOP_WIDTH);
});

afterEach(() => {
  cleanup();
});

describe("Admin Settings: only Basic starts open", () => {
  test("on the Settings landing route from the nav menu, Authentication is highlighted by default (#13011)", async () => {
    expect(adminRoute(PageMap.SETTINGS)).toBe("/admin/settings/authentication");

    for (const path of [
      adminRoute(PageMap.SETTINGS),
      "/admin/settings",
      "/admin/settings/host",
    ]) {
      goTo(path);
      await renderMenu(<AdminSettingsSideMenu />);

      expect(isExpanded("Basic")).toBe(true);
      expect(activeLinkTitles()).toEqual(["Authentication"]);
      cleanup();
    }
  });

  test("on a Global SSO or Global OIDC provider detail page, Single Sign-On stays highlighted", async () => {
    for (const page of [
      PageMap.SETTINGS_GLOBAL_SSO_VIEW,
      PageMap.SETTINGS_GLOBAL_OIDC_VIEW,
    ]) {
      goTo(adminRoute(page, PROJECT_MODEL_ID));
      await renderMenu(<AdminSettingsSideMenu />);

      expect(isExpanded("Basic")).toBe(true);
      expect(activeLinkTitles()).toEqual(["Single Sign-On"]);
      cleanup();
    }
  });

  test("on the Authentication page, every section after Basic is folded", async () => {
    goTo(adminRoute(PageMap.SETTINGS_AUTHENTICATION));
    await renderMenu(<AdminSettingsSideMenu />);

    expect(sectionStates()).toEqual([
      { title: "Basic", expanded: true },
      { title: "Notifications", expanded: false },
      { title: "Shared with All Projects", expanded: false },
      { title: "Server", expanded: false },
    ]);
    expect(sectionBody("Notifications")).toHaveClass(
      "max-h-0",
      "opacity-0",
      "invisible",
    );
  });

  test("folds the same sections in any language", async () => {
    mockLanguage = "another language";
    goTo(adminRoute(PageMap.SETTINGS_AUTHENTICATION));
    await renderMenu(<AdminSettingsSideMenu />);

    expect(sectionStates()).toEqual([
      { title: "«Basic»", expanded: true },
      { title: "«Notifications»", expanded: false },
      { title: "«Shared with All Projects»", expanded: false },
      { title: "«Server»", expanded: false },
    ]);
  });

  test.each([
    [PageMap.SETTINGS_SMTP, "Notifications", "Emails"],
    [
      PageMap.SETTINGS_PUSH_NOTIFICATIONS,
      "Notifications",
      "Push Notifications",
    ],
    [
      PageMap.SETTINGS_LLM_PROVIDERS,
      "Shared with All Projects",
      "Global LLM Providers",
    ],
    [
      PageMap.SETTINGS_GLOBAL_RUNNERS,
      "Shared with All Projects",
      "Global Runners",
    ],
    [PageMap.SETTINGS_PROBES, "Shared with All Projects", "Global Probes"],
    [PageMap.SETTINGS_DATA_RETENTION, "Server", "Data Retention"],
    // Single sign-on, under Basic: no folded "Authentication" section of its own.
    [PageMap.SETTINGS_SSO, "Basic", "Single Sign-On"],
    // The products every project on the server offers (#6815), under Basic.
    [PageMap.SETTINGS_PRODUCTS, "Basic", "Products"],
    [PageMap.SETTINGS_API_KEY, "Server", "API Key"],
    // Every project's default telemetry ingestion budgets (#5917).
    [PageMap.SETTINGS_INGESTION_BUDGETS, "Server", "Ingestion Budgets"],
  ])(
    "the %s page opens %s and marks %s",
    async (page: string, section: string, entry: string) => {
      goTo(adminRoute(page));
      await renderMenu(<AdminSettingsSideMenu />);

      expect(isExpanded(section)).toBe(true);
      expect(activeLinkTitles()).toEqual([entry]);
      expect(isExpanded("Basic")).toBe(true);
    },
  );

  /*
   * Single sign-on is one entry under Basic, beside Authentication: the SAML
   * and OIDC providers and Require SSO to Sign In on one page. It was "Global
   * SSO" and "Global OIDC" in a folded section that was also called
   * Authentication, and the switch was on the Authentication page. Products
   * (#6815) follows them: what the server offers every project is as basic
   * as who may sign in.
   */
  test("Basic holds Authentication, Single Sign-On and Products on Community Edition (no Help and Support or Global SSO)", async () => {
    goTo(adminRoute(PageMap.SETTINGS_AUTHENTICATION));
    await renderMenu(<AdminSettingsSideMenu />);

    expect(
      linksIn("Basic").map((link: MenuLink): string => {
        return link.title;
      }),
    ).toEqual(["Authentication", "Single Sign-On", "Products"]);
    expect(
      linksIn("Basic").map((link: MenuLink): string => {
        return link.href;
      }),
    ).toEqual([
      "/admin/settings/authentication",
      "/admin/settings/sso",
      "/admin/settings/products",
    ]);
    expect(document.body.textContent).not.toMatch(/Global (SSO|OIDC)/);
    expect(document.body.textContent).not.toContain("Help and Support");
  });

  test("a folded section opens with a click", async () => {
    goTo(adminRoute(PageMap.SETTINGS_AUTHENTICATION));
    await renderMenu(<AdminSettingsSideMenu />);

    fireEvent.click(sectionToggle("Notifications"));

    expect(isExpanded("Notifications")).toBe(true);
    /*
     * Every way the Community Edition reaches people, push among them.
     * Custom channels are an Enterprise page (ee/AdminDashboard/
     * CustomChannels): the Enterprise plugin draws their entry, and the
     * Community menu has none.
     */
    expect(linksIn("Notifications")).toEqual([
      { title: "Emails", href: "/admin/settings/smtp" },
      { title: "Call and SMS", href: "/admin/settings/call-and-sms" },
      { title: "WhatsApp", href: "/admin/settings/whatsapp" },
      { title: "Telegram", href: "/admin/settings/telegram" },
      {
        title: "Push Notifications",
        href: "/admin/settings/push-notifications",
      },
    ]);
    expect(document.body.textContent).not.toContain("Custom Channels");
  });
});

/*
 * OneUptime Health's menu, by what it is opened for (#13562). It had 20
 * entries, 13 of them open in one Overview section, and at 1280 by 900 its
 * Diagnostics and Maintenance were below the window, behind the menu's own
 * scroll bar. How this instance is doing and each part of it stay open now,
 * the parts in the order of their tiles on Overview, and fit that window.
 * The tools fold, and open by themselves on their own pages. Every page
 * keeps its address.
 */
interface HealthMenuEntry {
  title: string;
  page: string;
  href: string;
}

interface HealthMenuSection {
  title: string;
  expanded: boolean;
  entries: ReadonlyArray<HealthMenuEntry>;
}

const HEALTH_MENU: ReadonlyArray<HealthMenuSection> = [
  {
    title: "Overview",
    expanded: true,
    entries: [
      // Named as its page is titled; it was Instance Overview.
      { title: "Overview", page: PageMap.HEALTH, href: "/admin/health" },
      {
        title: "History",
        page: PageMap.HEALTH_HISTORY,
        href: "/admin/health/history",
      },
      // Who is told of an outage (#18913).
      {
        title: "Outage Notifications",
        page: PageMap.HEALTH_OUTAGE_NOTIFICATIONS,
        href: "/admin/health/outage-notifications",
      },
    ],
  },
  {
    title: "Components",
    expanded: true,
    entries: [
      {
        title: "Processes",
        page: PageMap.HEALTH_PROCESSES,
        href: "/admin/health/processes",
      },
      {
        title: "PostgreSQL",
        page: PageMap.HEALTH_POSTGRES,
        href: "/admin/health/postgres",
      },
      {
        title: "ClickHouse",
        page: PageMap.HEALTH_CLICKHOUSE,
        href: "/admin/health/clickhouse",
      },
      {
        title: "Valkey",
        page: PageMap.HEALTH_REDIS,
        href: "/admin/health/redis",
      },
      {
        title: "Background Queues",
        page: PageMap.HEALTH_QUEUES,
        href: "/admin/health/queues",
      },
      // Five kinds of finding link it (#12795); the fleet is on it (#13563).
      {
        title: "Global Probes",
        page: PageMap.HEALTH_PROBES,
        href: "/admin/health/probes",
      },
      // Your address, visitor addresses, custom domains and outbound (#12982).
      {
        title: "Network & domains",
        page: PageMap.HEALTH_NETWORK,
        href: "/admin/health/network",
      },
      {
        title: "Delivery",
        page: PageMap.HEALTH_DELIVERY,
        href: "/admin/health/delivery",
      },
    ],
  },
  {
    title: "Diagnostics",
    expanded: false,
    entries: [
      // Every edition's log lines (#12830).
      {
        title: "Diagnostic Logs",
        page: PageMap.HEALTH_LOGS,
        href: "/admin/health/logs",
      },
      {
        title: "Health log",
        page: PageMap.HEALTH_INSTANCE_LOGS,
        href: "/admin/health/instance-logs",
      },
      {
        title: "Capacity",
        page: PageMap.HEALTH_CAPACITY,
        href: "/admin/health/capacity",
      },
      {
        title: "Versions",
        page: PageMap.HEALTH_VERSIONS,
        href: "/admin/health/versions",
      },
      {
        title: "Scheduled Jobs",
        page: PageMap.HEALTH_SCHEDULED_JOBS,
        href: "/admin/health/scheduled-jobs",
      },
      {
        title: "Telemetry",
        page: PageMap.HEALTH_TELEMETRY,
        href: "/admin/health/telemetry",
      },
      {
        title: "Query Console",
        page: PageMap.HEALTH_QUERY,
        href: "/admin/health/query",
      },
    ],
  },
  {
    title: "Maintenance",
    expanded: false,
    entries: [
      {
        title: "Migrations",
        page: PageMap.HEALTH_MIGRATIONS,
        href: "/admin/health/migrations",
      },
      {
        title: "Support Bundle",
        page: PageMap.HEALTH_SUPPORT_BUNDLE,
        href: "/admin/health/support-bundle",
      },
    ],
  },
];

describe("Admin Health: how this instance is doing, then each part of it", () => {
  test("Overview and Components are open; Diagnostics and Maintenance fold", async () => {
    goTo(adminRoute(PageMap.HEALTH));
    await renderMenu(<AdminHealthSideMenu />);

    expect(sectionStates()).toEqual(
      HEALTH_MENU.map((section: HealthMenuSection): SectionState => {
        return { title: section.title, expanded: section.expanded };
      }),
    );
    expect(sectionBody("Diagnostics")).toHaveClass(
      "max-h-0",
      "opacity-0",
      "invisible",
    );
  });

  test("folds the same sections in any language", async () => {
    mockLanguage = "another language";
    goTo(adminRoute(PageMap.HEALTH));
    await renderMenu(<AdminHealthSideMenu />);

    expect(sectionStates()).toEqual([
      { title: "«Overview»", expanded: true },
      { title: "«Components»", expanded: true },
      { title: "«Diagnostics»", expanded: false },
      { title: "«Maintenance»", expanded: false },
    ]);
  });

  test("lists every page in its section, in this order, at the address it had", async () => {
    goTo(adminRoute(PageMap.HEALTH));
    await renderMenu(<AdminHealthSideMenu />);

    for (const section of HEALTH_MENU) {
      expect({ section: section.title, links: linksIn(section.title) }).toEqual(
        {
          section: section.title,
          links: section.entries.map((entry: HealthMenuEntry): MenuLink => {
            return { title: entry.title, href: entry.href };
          }),
        },
      );

      for (const entry of section.entries) {
        expect(adminRoute(entry.page)).toBe(entry.href);
      }
    }
  });

  test.each(
    HEALTH_MENU.flatMap(
      (section: HealthMenuSection): Array<[string, string, string]> => {
        return section.entries.map(
          (entry: HealthMenuEntry): [string, string, string] => {
            return [entry.page, section.title, entry.title];
          },
        );
      },
    ),
  )(
    "the %s page opens %s and marks %s, and folds the rest as they were",
    async (page: string, section: string, entry: string) => {
      goTo(adminRoute(page));
      await renderMenu(<AdminHealthSideMenu />);

      expect(activeLinkTitles()).toEqual([entry]);
      expect(sectionStates()).toEqual(
        HEALTH_MENU.map((candidate: HealthMenuSection): SectionState => {
          return {
            title: candidate.title,
            expanded: candidate.expanded || candidate.title === section,
          };
        }),
      );
    },
  );

  test("a folded section opens with a click", async () => {
    goTo(adminRoute(PageMap.HEALTH));
    await renderMenu(<AdminHealthSideMenu />);

    fireEvent.click(sectionToggle("Maintenance"));

    expect(isExpanded("Maintenance")).toBe(true);
    expect(isExpanded("Diagnostics")).toBe(false);
  });
});

describe("a project in the Admin Dashboard: its members first", () => {
  test("without billing: Basic and Members open, Advanced folded", async () => {
    goTo(adminRoute(PageMap.PROJECT_VIEW, PROJECT_MODEL_ID));
    await renderMenu(<AdminProjectSideMenu modelId={PROJECT_MODEL_ID} />);

    expect(sectionStates()).toEqual([
      { title: "Basic", expanded: true },
      { title: "Members", expanded: true },
      { title: "Advanced", expanded: false },
    ]);
  });

  /*
   * Customer Support Access had a Support section of its own, for that one
   * entry; it is the first entry of Advanced now (#9216).
   */
  test("with billing: Billing and Advanced fold, in any language", async () => {
    billingEnabledForTest = true;

    for (const language of ["English", "another language"] as const) {
      mockLanguage = language;
      goTo(adminRoute(PageMap.PROJECT_VIEW, PROJECT_MODEL_ID));
      await renderMenu(<AdminProjectSideMenu modelId={PROJECT_MODEL_ID} />);

      expect({
        language,
        expanded: sectionStates().map((state: SectionState): boolean => {
          return state.expanded;
        }),
      }).toEqual({ language, expanded: [true, true, false, false] });

      cleanup();
    }
  });

  test("with billing, the Subscription page opens Billing", async () => {
    billingEnabledForTest = true;
    goTo(adminRoute(PageMap.PROJECT_SUBSCRIPTION, PROJECT_MODEL_ID));
    await renderMenu(<AdminProjectSideMenu modelId={PROJECT_MODEL_ID} />);

    expect(isExpanded("Billing")).toBe(true);
    expect(isExpanded("Advanced")).toBe(false);
    expect(activeLinkTitles()).toEqual(["Subscription"]);
  });

  test("with billing, the Invoices page opens Billing, which it sits in", async () => {
    billingEnabledForTest = true;
    goTo(adminRoute(PageMap.PROJECT_INVOICES, PROJECT_MODEL_ID));
    await renderMenu(<AdminProjectSideMenu modelId={PROJECT_MODEL_ID} />);

    expect(isExpanded("Billing")).toBe(true);
    expect(isExpanded("Advanced")).toBe(false);
    expect(activeLinkTitles()).toEqual(["Invoices"]);
  });

  test("with billing, the Customer Support Access page opens Advanced, which leads with it (#9216)", async () => {
    billingEnabledForTest = true;
    goTo(adminRoute(PageMap.PROJECT_SUPPORT, PROJECT_MODEL_ID));
    await renderMenu(<AdminProjectSideMenu modelId={PROJECT_MODEL_ID} />);

    expect(sectionTitlesInOrder()).toEqual([
      "Basic",
      "Members",
      "Billing",
      "Advanced",
    ]);
    expect(isExpanded("Advanced")).toBe(true);
    expect(isExpanded("Billing")).toBe(false);
    expect(activeLinkTitles()).toEqual(["Customer Support Access"]);
    expect(linksIn("Advanced")).toEqual([
      {
        title: "Customer Support Access",
        href: adminRoute(PageMap.PROJECT_SUPPORT, PROJECT_MODEL_ID),
      },
      {
        title: "Delete Project",
        href: adminRoute(PageMap.PROJECT_DELETE, PROJECT_MODEL_ID),
      },
    ]);
  });
});
