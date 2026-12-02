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
 * from the environment: the project Settings menu grows a Billing section
 * with it, and CI and a bare `npx jest` disagree about the default. Both are
 * exercised below.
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

// Badge counts: nothing open, nothing to count, no network.
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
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

import AlertViewSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/View/SideMenu";
import CephClusterSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Ceph/View/SideMenu";
import DockerSwarmClusterSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/DockerSwarm/View/SideMenu";
import UserProfileSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Global/UserProfile/SideMenu";
import KubernetesClusterSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/SideMenu";
import ProjectSettingsSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Settings/SideMenu";
import StatusPageSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/SideMenu";
import UserSettingsSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/UserSettings/SideMenu";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import ConnectedWorkspaces from "../../../../App/FeatureSet/Dashboard/src/Utils/Workspace/ConnectedWorkspaces";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import {
  DESKTOP_WIDTH,
  MOBILE_WIDTH,
  MenuLink,
  PROJECT_ID,
  activeLinkTitles,
  goTo,
  iconCountIn,
  isExpanded,
  linksIn,
  mobileSummaryText,
  renderMenu,
  routeFor,
  sectionBody,
  sectionTitlesInOrder,
  sectionToggle,
  setViewportWidth,
} from "./SideMenuHarness";

/*
 * "Collapsing things in the side menu that are not used frequently ... for
 * every side menu across the project" (the maintainer).
 *
 * Most sections fold by their title, the same in every menu (Settings,
 * Rules, Workspace, AI, Logs and the rest: SideMenuSectionState.ts), and the
 * sweep in RarelyUsedMenuSectionsCollapsed.test.tsx holds every menu to
 * that. These are the menus that also fold a section titled for its own
 * subject, and so say it themselves: each is pinned here with its menu as
 * the person sees it on the page it opens to, and with the folded section
 * opening by itself on one of its pages.
 */

const MODEL_ID: string = "0193c0de-5555-4aaa-8bbb-000000000005";

interface SectionState {
  title: string;
  expanded: boolean;
}

function sectionStates(): Array<SectionState> {
  return sectionTitlesInOrder().map((title: string): SectionState => {
    return { title, expanded: isExpanded(title) };
  });
}

// A resource page's address, with the resource's id filled in.
function viewRoute(pageMapKey: string): string {
  return RouteUtil.populateRouteParams(RouteMap[pageMapKey] as Route, {
    modelId: new ObjectID(MODEL_ID),
  }).toString();
}

function hrefsIn(title: string): Array<string> {
  return linksIn(title).map((link: MenuLink): string => {
    return link.href;
  });
}

beforeEach(() => {
  billingEnabledForTest = false;
  setViewportWidth(DESKTOP_WIDTH);
  goTo(`/dashboard/${PROJECT_ID}`);
});

afterEach(() => {
  cleanup();
});

describe("project Settings: only Basic starts open", () => {
  async function renderSettingsMenuAt(page: string): Promise<void> {
    goTo(routeFor(page));
    await renderMenu(<ProjectSettingsSideMenu />);
  }

  test("on the Project page, every section after Basic is folded down to its title", async () => {
    await renderSettingsMenuAt(PageMap.SETTINGS);

    expect(sectionStates()).toEqual([
      { title: "Basic", expanded: true },
      { title: "Workspace", expanded: false },
      { title: "Telemetry & APM", expanded: false },
      { title: "Notifications", expanded: false },
      { title: "AI", expanded: false },
      { title: "Advanced", expanded: false },
      { title: "Security", expanded: false },
      { title: "Danger Zone", expanded: false },
    ]);
    expect(sectionBody("Telemetry & APM")).toHaveClass(
      "max-h-0",
      "opacity-0",
      "invisible",
    );
  });

  test("with billing on, Billing and Invoices sits before Security and is folded too", async () => {
    billingEnabledForTest = true;
    await renderSettingsMenuAt(PageMap.SETTINGS);

    expect(sectionStates()).toEqual([
      { title: "Basic", expanded: true },
      { title: "Workspace", expanded: false },
      { title: "Telemetry & APM", expanded: false },
      { title: "Notifications", expanded: false },
      { title: "AI", expanded: false },
      { title: "Advanced", expanded: false },
      { title: "Billing and Invoices", expanded: false },
      { title: "Security", expanded: false },
      { title: "Danger Zone", expanded: false },
    ]);
  });

  test("with billing on, the Billing page opens Billing and Invoices", async () => {
    billingEnabledForTest = true;
    await renderSettingsMenuAt(PageMap.SETTINGS_BILLING);

    expect(isExpanded("Billing and Invoices")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Billing"]);
    expect(isExpanded("Security")).toBe(false);
  });

  test.each([
    [
      PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS,
      "Telemetry & APM",
      "Ingestion Keys",
    ],
    [PageMap.SETTINGS_TELEMETRY_SETTINGS, "Telemetry & APM", "Data Retention"],
    // Usage is on every install, billing or not (issue #5916).
    [PageMap.SETTINGS_USAGE_HISTORY, "Telemetry & APM", "Usage"],
    [PageMap.SETTINGS_SLACK_INTEGRATION, "Workspace", "Slack"],
    [
      PageMap.SETTINGS_NOTIFICATION_SETTINGS,
      "Notifications",
      "Notification Channels",
    ],
    [PageMap.SETTINGS_AI_FEATURES, "AI", "AI Features"],
    [PageMap.SETTINGS_AI_RESULTS, "AI", "AI Results"],
    [PageMap.SETTINGS_APIKEYS, "Advanced", "API Keys"],
    [PageMap.SETTINGS_IMPORT_FROM_TOOL, "Advanced", "Import from another tool"],
    [PageMap.SETTINGS_SSO, "Security", "SSO"],
    [PageMap.SETTINGS_AUDIT_LOGS, "Security", "Audit Logs"],
    [PageMap.SETTINGS_AUDIT_LOGS_SETTINGS, "Security", "Audit Logs"],
    [PageMap.SETTINGS_AUDIT_LOGS_EXPORT, "Security", "Audit Logs"],
    [PageMap.SETTINGS_DANGERZONE, "Danger Zone", "Delete Project"],
  ])(
    "the %s page opens %s and marks %s",
    async (page: string, section: string, entry: string) => {
      await renderSettingsMenuAt(page);

      expect(isExpanded(section)).toBe(true);
      expect(sectionBody(section)).not.toHaveClass("invisible");
      expect(activeLinkTitles()).toEqual([entry]);
      // Basic stays open on every page: the project itself is always a click away.
      expect(isExpanded("Basic")).toBe(true);
    },
  );

  test("a folded section opens with a click", async () => {
    await renderSettingsMenuAt(PageMap.SETTINGS);

    fireEvent.click(sectionToggle("Telemetry & APM"));

    expect(isExpanded("Telemetry & APM")).toBe(true);
    expect(
      linksIn("Telemetry & APM").map((link: MenuLink): string => {
        return link.title;
      }),
    ).toEqual([
      "Ingestion Keys",
      "Data Retention",
      "Privacy & Scrubbing",
      "Usage",
    ]);
  });

  test("with billing on, Usage stays under Telemetry & APM, and Billing and Invoices holds billing alone", async () => {
    billingEnabledForTest = true;
    await renderSettingsMenuAt(PageMap.SETTINGS_USAGE_HISTORY);

    expect(isExpanded("Telemetry & APM")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Usage"]);
    expect(
      linksIn("Billing and Invoices").map((link: MenuLink): string => {
        return link.title;
      }),
    ).toEqual(["Billing", "Invoices"]);
  });

  test("on a phone, the menu names the section and page", async () => {
    setViewportWidth(MOBILE_WIDTH);
    await renderSettingsMenuAt(PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS);

    expect(mobileSummaryText()).toContain("Telemetry & APM / Ingestion Keys");
  });

  /*
   * "This should be in the advanced section in the side menu." (the
   * maintainer). A project brings its team over from another tool once,
   * when it starts, so the import waits last in Advanced, folded with the
   * settings few people open; Basic keeps the project itself, the products
   * it shows and its labels.
   */
  describe("Import from another tool waits in Advanced", () => {
    /*
     * Products (#6814) is a choice about the whole project, so it sits with
     * the project itself, between Project and Labels.
     */
    test("Basic holds the project, its products, its labels, Connect Data Sources, and Member Onboarding, each with its icon", async () => {
      await renderSettingsMenuAt(PageMap.SETTINGS);

      expect(linksIn("Basic")).toEqual([
        { title: "Project", href: routeFor(PageMap.SETTINGS) },
        { title: "Products", href: routeFor(PageMap.SETTINGS_PRODUCTS) },
        { title: "Labels", href: routeFor(PageMap.SETTINGS_LABELS) },
        {
          title: "Connect Data Sources",
          href: routeFor(PageMap.SETTINGS_CONNECT),
        },
        {
          title: "Member Onboarding",
          href: routeFor(PageMap.SETTINGS_MEMBER_ONBOARDING),
        },
      ]);
      expect(iconCountIn("Basic")).toBe(5);
    });

    test("on the Project page it is folded away in Advanced, and a click on Advanced shows it last", async () => {
      await renderSettingsMenuAt(PageMap.SETTINGS);

      expect(isExpanded("Advanced")).toBe(false);
      expect(sectionBody("Advanced")).toHaveClass(
        "max-h-0",
        "opacity-0",
        "invisible",
      );

      fireEvent.click(sectionToggle("Advanced"));

      expect(isExpanded("Advanced")).toBe(true);
      expect(sectionBody("Advanced")).not.toHaveClass("invisible");
      expect(linksIn("Advanced")).toEqual([
        { title: "Domains", href: routeFor(PageMap.SETTINGS_DOMAINS) },
        { title: "API Keys", href: routeFor(PageMap.SETTINGS_APIKEYS) },
        {
          title: "Import from another tool",
          href: routeFor(PageMap.SETTINGS_IMPORT_FROM_TOOL),
        },
      ]);
      // Every entry keeps its icon: the import's inbox-with-arrow came along.
      expect(iconCountIn("Advanced")).toBe(3);
      // Opening one section leaves the others as they were.
      expect(isExpanded("Basic")).toBe(true);
      expect(isExpanded("Security")).toBe(false);
    });

    test("the menu links the import page once", async () => {
      await renderSettingsMenuAt(PageMap.SETTINGS);

      expect(
        hrefsIn("Advanced").filter((href: string): boolean => {
          return href === routeFor(PageMap.SETTINGS_IMPORT_FROM_TOOL);
        }),
      ).toHaveLength(1);
      expect(hrefsIn("Basic")).not.toContain(
        routeFor(PageMap.SETTINGS_IMPORT_FROM_TOOL),
      );
    });

    test.each([
      ["off", false],
      ["on", true],
    ])(
      "with billing %s, the import page opens Advanced by itself, marks the import, and opens nothing else that folds",
      async (_billing: string, billingEnabled: boolean) => {
        billingEnabledForTest = billingEnabled;
        await renderSettingsMenuAt(PageMap.SETTINGS_IMPORT_FROM_TOOL);

        expect(sectionStates()).toEqual([
          { title: "Basic", expanded: true },
          { title: "Workspace", expanded: false },
          { title: "Telemetry & APM", expanded: false },
          { title: "Notifications", expanded: false },
          { title: "AI", expanded: false },
          { title: "Advanced", expanded: true },
          ...(billingEnabled
            ? [{ title: "Billing and Invoices", expanded: false }]
            : []),
          { title: "Security", expanded: false },
          { title: "Danger Zone", expanded: false },
        ]);
        expect(activeLinkTitles()).toEqual(["Import from another tool"]);
        expect(sectionBody("Advanced")).not.toHaveClass("invisible");
      },
    );

    test("on a phone, the import page's menu names Advanced and the page", async () => {
      setViewportWidth(MOBILE_WIDTH);
      await renderSettingsMenuAt(PageMap.SETTINGS_IMPORT_FROM_TOOL);

      expect(mobileSummaryText()).toContain(
        "Advanced / Import from another tool",
      );
      expect(mobileSummaryText()).not.toContain("Basic");
    });
  });
});

describe("User Settings: the checklist and how you are reached start open", () => {
  /*
   * The Workspace section lists the chat workspaces the project has
   * connected, and is left out when it has none. Here both are connected;
   * WorkspaceMenusConnected.test.tsx has the rest.
   */
  beforeEach(() => {
    window.localStorage.clear();
    ConnectedWorkspaces.reset();
    ConnectedWorkspaces.setConnected(PROJECT_ID, [
      WorkspaceType.Slack,
      WorkspaceType.MicrosoftTeams,
    ]);
  });

  afterEach(() => {
    ConnectedWorkspaces.reset();
  });

  async function renderUserSettingsMenuAt(page: string): Promise<void> {
    goTo(routeFor(page));
    await renderMenu(<UserSettingsSideMenu />);
  }

  test("on the Setup Checklist, the sections after Alerts & Notifications are folded", async () => {
    await renderUserSettingsMenuAt(PageMap.USER_SETTINGS_SETUP);

    expect(sectionStates()).toEqual([
      { title: "Get Started", expanded: true },
      { title: "Alerts & Notifications", expanded: true },
      { title: "Paging & Calls", expanded: false },
      { title: "Profile & Calendar", expanded: false },
      { title: "Workspace", expanded: false },
    ]);
  });

  test("in a project with no workspace connected, there is no Workspace section", async () => {
    ConnectedWorkspaces.setConnected(PROJECT_ID, []);
    await renderUserSettingsMenuAt(PageMap.USER_SETTINGS_SETUP);

    expect(sectionTitlesInOrder()).not.toContain("Workspace");
    expect(sectionTitlesInOrder()[sectionTitlesInOrder().length - 1]).toBe(
      "Profile & Calendar",
    );
  });

  /*
   * How you are reached is one page (How to Reach Me, #6820: one ladder,
   * with a tab per kind behind it), among the pages people come here for:
   * it opens nothing folded, and no section of its own is left behind for it.
   */
  test("How to Reach Me sits in Alerts & Notifications, right after the methods it uses", async () => {
    await renderUserSettingsMenuAt(PageMap.USER_SETTINGS_SETUP);

    expect(linksIn("Alerts & Notifications")).toEqual([
      {
        title: "Notification Methods",
        href: routeFor(PageMap.USER_SETTINGS_NOTIFICATION_METHODS),
      },
      {
        title: "How to Reach Me",
        href: routeFor(PageMap.USER_SETTINGS_ON_CALL_RULES),
      },
      {
        title: "Notification Settings",
        href: routeFor(PageMap.USER_SETTINGS_NOTIFICATION_SETTINGS),
      },
      {
        title: "Email Preferences",
        href: routeFor(PageMap.USER_SETTINGS_EMAIL_PREFERENCES),
      },
    ]);
    expect(sectionTitlesInOrder()).not.toContain("Incident On-Call");
    expect(sectionTitlesInOrder()).not.toContain("Alert On-Call");
  });

  test("the How to Reach Me page marks its entry and opens nothing folded", async () => {
    await renderUserSettingsMenuAt(PageMap.USER_SETTINGS_ON_CALL_RULES);

    expect(activeLinkTitles()).toEqual(["How to Reach Me"]);
    expect(isExpanded("Alerts & Notifications")).toBe(true);
    expect(isExpanded("Paging & Calls")).toBe(false);
  });

  test.each([
    [PageMap.USER_SETTINGS_ON_CALL_LOGS, "Paging & Calls", "On-Call Logs"],
    [
      PageMap.USER_SETTINGS_INCOMING_CALL_PHONE_NUMBERS,
      "Paging & Calls",
      "Incoming Phone Numbers",
    ],
    [
      PageMap.USER_SETTINGS_ON_CALL_CALENDAR_FEED,
      "Profile & Calendar",
      "Calendar Feed",
    ],
    [PageMap.USER_SETTINGS_SLACK_INTEGRATION, "Workspace", "Slack"],
    [
      PageMap.USER_SETTINGS_CUSTOM_FIELDS,
      "Profile & Calendar",
      "Custom Fields",
    ],
  ])(
    "the %s page opens %s and marks %s",
    async (page: string, section: string, entry: string) => {
      await renderUserSettingsMenuAt(page);

      expect(isExpanded(section)).toBe(true);
      expect(activeLinkTitles()).toEqual([entry]);
      expect(isExpanded("Alerts & Notifications")).toBe(true);
    },
  );

  // A single on-call log's timeline is not in the menu; its log list is.
  test("a timeline under On-Call Logs opens Paging & Calls", async () => {
    goTo(viewRoute(PageMap.USER_SETTINGS_ON_CALL_LOGS_TIMELINE));
    await renderMenu(<UserSettingsSideMenu />);

    expect(isExpanded("Paging & Calls")).toBe(true);
    expect(isExpanded("Profile & Calendar")).toBe(false);
  });

  /*
   * Four of its sections held one page each, and "On-Call Logs" sat under a
   * heading of its own name (#9134). They are two sections of related pages.
   */
  test("Paging & Calls and Profile & Calendar each hold their pages", async () => {
    await renderUserSettingsMenuAt(PageMap.USER_SETTINGS_SETUP);

    expect(linksIn("Paging & Calls")).toEqual([
      {
        title: "On-Call Logs",
        href: routeFor(PageMap.USER_SETTINGS_ON_CALL_LOGS),
      },
      {
        title: "Incoming Phone Numbers",
        href: routeFor(PageMap.USER_SETTINGS_INCOMING_CALL_PHONE_NUMBERS),
      },
    ]);
    expect(linksIn("Profile & Calendar")).toEqual([
      {
        title: "Calendar Feed",
        href: routeFor(PageMap.USER_SETTINGS_ON_CALL_CALENDAR_FEED),
      },
      {
        title: "Custom Fields",
        href: routeFor(PageMap.USER_SETTINGS_CUSTOM_FIELDS),
      },
    ]);

    for (const gone of [
      "On-Call Logs",
      "Incoming Call Policy",
      "Calendar",
      "Profile",
    ]) {
      expect(sectionTitlesInOrder()).not.toContain(gone);
    }
  });
});

describe("your profile: Security and the Danger Zone are folded", () => {
  test("on the profile overview, only Basic is open", async () => {
    goTo(routeFor(PageMap.USER_PROFILE_OVERVIEW));
    await renderMenu(<UserProfileSideMenu />);

    expect(sectionStates()).toEqual([
      { title: "Basic", expanded: true },
      { title: "Security", expanded: false },
      { title: "Danger Zone", expanded: false },
    ]);
  });

  test("the password page opens Security", async () => {
    goTo(routeFor(PageMap.USER_PROFILE_PASSWORD));
    await renderMenu(<UserProfileSideMenu />);

    expect(isExpanded("Security")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Password Management"]);
    expect(isExpanded("Danger Zone")).toBe(false);
  });
});

describe("a Kubernetes cluster: what a visit starts with stays open", () => {
  async function renderClusterMenuAt(page: string): Promise<void> {
    goTo(viewRoute(page));
    await renderMenu(
      <KubernetesClusterSideMenu modelId={new ObjectID(MODEL_ID)} />,
    );
  }

  test("on the cluster's overview, Basic and Workloads stay open while secondary sections fold", async () => {
    await renderClusterMenuAt(PageMap.KUBERNETES_CLUSTER_VIEW);

    expect(sectionStates()).toEqual([
      { title: "Basic", expanded: true },
      { title: "AI", expanded: false },
      { title: "Telemetry", expanded: false },
      { title: "Workloads", expanded: true },
      { title: "Infrastructure", expanded: false },
      { title: "Scaling", expanded: false },
      { title: "Observability", expanded: false },
      { title: "Activity", expanded: false },
      { title: "Developer", expanded: false },
      { title: "Advanced", expanded: false },
    ]);
  });

  test.each([
    [PageMap.KUBERNETES_CLUSTER_VIEW_HPAS, "Scaling", "HPAs"],
    // A cluster's events sit open under Telemetry, beside Logs (issue #5179).
    [PageMap.KUBERNETES_CLUSTER_VIEW_EVENTS, "Telemetry", "Events"],
    [
      PageMap.KUBERNETES_CLUSTER_VIEW_CONTROL_PLANE,
      "Observability",
      "Control Plane",
    ],
    [PageMap.KUBERNETES_CLUSTER_VIEW_AI_INSIGHTS, "AI", "Insights"],
    // Only AI's Activity is marked, never Telemetry's Logs as well.
    [PageMap.KUBERNETES_CLUSTER_VIEW_AI_LOGS, "AI", "Activity"],
  ])(
    "the %s page opens %s and marks %s",
    async (page: string, section: string, entry: string) => {
      await renderClusterMenuAt(page);

      expect(isExpanded(section)).toBe(true);
      expect(activeLinkTitles()).toEqual([entry]);
    },
  );

  test("the folded sections still hold every page they held", async () => {
    await renderClusterMenuAt(PageMap.KUBERNETES_CLUSTER_VIEW);

    expect(hrefsIn("Scaling")).toEqual([
      viewRoute(PageMap.KUBERNETES_CLUSTER_VIEW_HPAS),
      viewRoute(PageMap.KUBERNETES_CLUSTER_VIEW_VPAS),
    ]);
    expect(hrefsIn("Observability")).toEqual([
      viewRoute(PageMap.KUBERNETES_CLUSTER_VIEW_CONTROL_PLANE),
      viewRoute(PageMap.KUBERNETES_CLUSTER_VIEW_SERVICE_MESH),
    ]);
  });

  /*
   * A cluster's events - its OOM kills, crash loops, failed mounts and the
   * autoscalers that cannot read their metrics - are where a dig into a
   * cluster starts (issue #5179): open from the overview on, right after
   * Logs, not folded into Observability.
   */
  test("Events sits under Telemetry, right after Logs, and opens Telemetry on visit", async () => {
    await renderClusterMenuAt(PageMap.KUBERNETES_CLUSTER_VIEW);

    expect(isExpanded("Telemetry")).toBe(false);
    expect(hrefsIn("Telemetry")).toEqual([
      viewRoute(PageMap.KUBERNETES_CLUSTER_VIEW_METRICS),
      viewRoute(PageMap.KUBERNETES_CLUSTER_VIEW_TRACES),
      viewRoute(PageMap.KUBERNETES_CLUSTER_VIEW_LOGS),
      viewRoute(PageMap.KUBERNETES_CLUSTER_VIEW_EVENTS),
      viewRoute(PageMap.KUBERNETES_CLUSTER_VIEW_PROFILES),
    ]);

    cleanup();
    await renderClusterMenuAt(PageMap.KUBERNETES_CLUSTER_VIEW_EVENTS);
    expect(isExpanded("Telemetry")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Events"]);
  });
});

describe("other resource pages that fold a section of their own", () => {
  test("a status page: what it shows stays open; its rules, audience and setup fold", async () => {
    goTo(viewRoute(PageMap.STATUS_PAGE_VIEW));
    await renderMenu(<StatusPageSideMenu modelId={new ObjectID(MODEL_ID)} />);

    expect(sectionStates()).toEqual([
      { title: "Overview", expanded: true },
      { title: "Resources", expanded: true },
      { title: "Rules", expanded: false },
      { title: "Subscribers", expanded: false },
      { title: "Branding", expanded: false },
      { title: "Developer", expanded: false },
      { title: "Advanced", expanded: false },
    ]);
  });

  /*
   * Access & Security and Sharing & Reports lead Advanced on a status page.
   */
  test("a status page's Access & Security page opens Advanced, where it sits first", async () => {
    goTo(viewRoute(PageMap.STATUS_PAGE_VIEW_AUTHENTICATION_SETTINGS));
    await renderMenu(<StatusPageSideMenu modelId={new ObjectID(MODEL_ID)} />);

    expect(isExpanded("Advanced")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Access & Security"]);
    expect(linksIn("Advanced")[0]).toEqual({
      title: "Access & Security",
      href: viewRoute(PageMap.STATUS_PAGE_VIEW_AUTHENTICATION_SETTINGS),
    });
    expect(isExpanded("Branding")).toBe(false);
  });

  test("a status page's subscriber list opens Subscribers", async () => {
    goTo(viewRoute(PageMap.STATUS_PAGE_VIEW_SUBSCRIBERS));
    await renderMenu(<StatusPageSideMenu modelId={new ObjectID(MODEL_ID)} />);

    expect(isExpanded("Subscribers")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Subscribers"]);
    expect(isExpanded("Branding")).toBe(false);
  });

  test("a status page's notification logs open Subscribers, where they sit", async () => {
    goTo(viewRoute(PageMap.STATUS_PAGE_VIEW_NOTIFICATION_LOGS));
    await renderMenu(<StatusPageSideMenu modelId={new ObjectID(MODEL_ID)} />);

    expect(isExpanded("Subscribers")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Notification Logs"]);
  });

  /*
   * An alert's menu has an incident's sections, and they fold the same
   * way: what the alert is and who works on it stay open, its logs fold.
   * Private Notes sits in Investigation, not in a "Notes" section of its
   * own (#9216).
   */
  test("an alert: its sections fold as an incident's do", async () => {
    goTo(viewRoute(PageMap.ALERT_VIEW));
    await renderMenu(<AlertViewSideMenu modelId={new ObjectID(MODEL_ID)} />);

    expect(sectionStates()).toEqual([
      { title: "Overview", expanded: true },
      { title: "Investigation", expanded: true },
      { title: "Team", expanded: true },
      { title: "Notifications", expanded: false },
      { title: "Developer", expanded: false },
      { title: "Advanced", expanded: false },
    ]);
  });

  test("an alert's Private Notes page is under Investigation, last", async () => {
    goTo(viewRoute(PageMap.ALERT_VIEW_INTERNAL_NOTE));
    await renderMenu(<AlertViewSideMenu modelId={new ObjectID(MODEL_ID)} />);

    expect(isExpanded("Investigation")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Private Notes"]);
    const investigation: Array<MenuLink> = linksIn("Investigation");

    expect(investigation[investigation.length - 1]).toEqual({
      title: "Private Notes",
      href: viewRoute(PageMap.ALERT_VIEW_INTERNAL_NOTE),
    });
  });

  test("an alert's On-Call Executions page is under Team, as an incident's is", async () => {
    goTo(viewRoute(PageMap.ALERT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS));
    await renderMenu(<AlertViewSideMenu modelId={new ObjectID(MODEL_ID)} />);

    expect(isExpanded("Team")).toBe(true);
    expect(activeLinkTitles()).toEqual(["On-Call Executions"]);
  });

  test("an alert's Notification Logs page opens Notifications", async () => {
    goTo(viewRoute(PageMap.ALERT_VIEW_NOTIFICATION_LOGS));
    await renderMenu(<AlertViewSideMenu modelId={new ObjectID(MODEL_ID)} />);

    expect(isExpanded("Notifications")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Notification Logs"]);
  });

  test("a Ceph cluster: its cluster log folds, its storage stays open", async () => {
    goTo(viewRoute(PageMap.CEPH_CLUSTER_VIEW));
    await renderMenu(<CephClusterSideMenu modelId={new ObjectID(MODEL_ID)} />);

    expect(isExpanded("Storage")).toBe(true);
    expect(isExpanded("Observability")).toBe(false);

    cleanup();
    goTo(viewRoute(PageMap.CEPH_CLUSTER_VIEW_CLUSTER_LOG));
    await renderMenu(<CephClusterSideMenu modelId={new ObjectID(MODEL_ID)} />);

    expect(isExpanded("Observability")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Cluster Log"]);
  });

  test("a Docker Swarm cluster: its secrets and configs fold, its workloads stay open", async () => {
    goTo(viewRoute(PageMap.DOCKER_SWARM_CLUSTER_VIEW));
    await renderMenu(
      <DockerSwarmClusterSideMenu modelId={new ObjectID(MODEL_ID)} />,
    );

    expect(isExpanded("Workloads")).toBe(true);
    expect(isExpanded("Infrastructure")).toBe(true);
    expect(isExpanded("Config")).toBe(false);

    cleanup();
    goTo(viewRoute(PageMap.DOCKER_SWARM_CLUSTER_VIEW_SECRETS));
    await renderMenu(
      <DockerSwarmClusterSideMenu modelId={new ObjectID(MODEL_ID)} />,
    );

    expect(isExpanded("Config")).toBe(true);
    expect(activeLinkTitles()).toEqual(["Secrets"]);
  });
});
