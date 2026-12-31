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
import {
  act,
  cleanup,
  fireEvent,
  RenderResult,
  screen,
} from "@testing-library/react";
import fs from "fs";
import path from "path";
import * as React from "react";
import { FunctionComponent } from "react";
import MonitorType from "../../Types/Monitor/MonitorType";
import ObjectID from "../../Types/ObjectID";
import SliType from "../../Types/ServiceLevelObjective/SliType";
import { forgetSideMenuCollapsed } from "../../UI/Components/SideMenu/useSideMenuCollapsed";
import API from "../../UI/Utils/API/API";
import {
  DESKTOP_WIDTH,
  PROJECT_ID,
  entryTitle,
  goTo,
  iconDrawing,
  renderMenu,
  setViewportWidth,
} from "./Dashboard/SideMenuHarness";

/*
 * A COLLAPSED SIDE MENU STILL SHOWS ITS PAGES (#22018).
 *
 * Collapsed, a side menu is a rail of icons: the entries the open menu shows
 * without unfolding anything. An icon has no words beside it, so there it is
 * all that tells one entry from the next: every entry has one, and no two of
 * a menu have the same drawing. Active Incidents and Active Episodes had, and
 * a host's Collector and its Processes.
 *
 * Folded sections count too (#22184): on its own pages a section joins the
 * rail, beside the entries that are always there. Half the menus had such a
 * pair - Recommendations and AI Assistants, All Hosts and the audit logs of
 * the rules - and nobody could say which was which without a tooltip.
 *
 * Every side menu of the Dashboard and the Admin Dashboard is found on disk
 * and drawn for real, open and then collapsed, so an entry added to any menu
 * is checked the day it is written. The entries that only some records have
 * are read from the source, by App's SideMenuIconsAudit.
 */

jest.mock("../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../UI/Config",
  ) as Record<string, unknown>;
  const config: Record<string, unknown> = { ...actual };

  // Billing pages exist where billing is on: draw their entries, too.
  Object.defineProperty(config, "BILLING_ENABLED", {
    enumerable: true,
    value: true,
  });

  return config;
});

// Counts and lookups: something open everywhere, no network.
jest.mock("../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      count: (): Promise<number> => {
        return Promise.resolve(3);
      },
      getList: (): Promise<unknown> => {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 10 });
      },
      getItem: (): Promise<null> => {
        return Promise.resolve(null);
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

jest.mock(
  "../../../App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationsSideMenuCount",
  () => {
    return {
      countActionableRecommendations: (): Promise<undefined> => {
        return Promise.resolve(undefined);
      },
    };
  },
);

const FEATURE_SETS: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
);

// A menu's module draws the shared SideMenu (an entry's only SideMenuItem).
const DRAWS_A_SIDE_MENU: RegExp =
  /from\s+"Common\/UI\/Components\/SideMenu\/SideMenu"/;

function sideMenuFilesUnder(folder: string): Array<string> {
  return fs
    .readdirSync(folder, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const entryPath: string = path.join(folder, entry.name);

      if (entry.isDirectory()) {
        return sideMenuFilesUnder(entryPath);
      }

      return entry.name.endsWith("SideMenu.tsx") &&
        DRAWS_A_SIDE_MENU.test(fs.readFileSync(entryPath, "utf8"))
        ? [entryPath]
        : [];
    });
}

const MENUS: Array<string> = ["Dashboard", "AdminDashboard"]
  .flatMap((app: string): Array<string> => {
    return sideMenuFilesUnder(path.join(FEATURE_SETS, app, "src"));
  })
  .map((file: string): string => {
    return path.relative(FEATURE_SETS, file).split(path.sep).join("/");
  })
  .sort();

// What the menus of one record ask of their page, with everything it can have.
const MENU_PROPS: Record<string, unknown> = {
  modelId: new ObjectID("0193c0de-4444-4aaa-8bbb-000000000004"),
  monitorType: MonitorType.Website,
  hasCustomFields: true,
  hasRecommendations: true,
  hasStreamedLogs: true,
  hasSecurityEvents: true,
  sliType: SliType.MonitorUptime,
  project: { _id: PROJECT_ID, isFeatureFlagMonitorGroupsEnabled: true },
};

interface EntryInSight {
  title: string;
  href: string;
}

const readEntry: (anchor: HTMLAnchorElement) => EntryInSight = (
  anchor: HTMLAnchorElement,
): EntryInSight => {
  return {
    title: entryTitle(anchor),
    href: anchor.getAttribute("href") || "",
  };
};

// Every entry, a folded section's too: its body stays mounted.
function allEntries(): Array<HTMLAnchorElement> {
  return Array.from(screen.getByRole("navigation").querySelectorAll("a"));
}

/*
 * The entries in sight: not in a folded section, which is "invisible" in the
 * open menu, and "hidden" in the collapsed one.
 */
function entriesInSight(): Array<HTMLAnchorElement> {
  return allEntries().filter((anchor: HTMLAnchorElement): boolean => {
    return anchor.closest(".invisible, .hidden") === null;
  });
}

/*
 * Drawn as it is found, on the page of its first entry: a menu whose only
 * section starts folded (the AI menu of Logs) is only ever met on a page of
 * its own, open.
 */
async function drawMenu(menu: string): Promise<void> {
  const Menu: FunctionComponent<Record<string, unknown>> = (
    jest.requireActual(path.join(FEATURE_SETS, menu)) as {
      default: FunctionComponent<Record<string, unknown>>;
    }
  ).default;

  goTo(`/dashboard/${PROJECT_ID}`);

  const rendered: RenderResult = await renderMenu(<Menu {...MENU_PROPS} />);

  goTo(
    screen.getByRole("navigation").querySelector("a")?.getAttribute("href") ||
      "",
  );
  await act(async () => {
    rendered.rerender(<Menu {...MENU_PROPS} />);
  });
}

function collapse(): void {
  fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));
}

// The first menu drawn loads the pages the menus share.
jest.setTimeout(180000);

describe("a collapsed side menu still shows its pages", () => {
  beforeEach(() => {
    window.localStorage.clear();
    forgetSideMenuCollapsed();
    setViewportWidth(DESKTOP_WIDTH);
    // A count that is asked for by itself stays unanswered.
    jest.spyOn(API, "post").mockReturnValue(new Promise<never>(() => {}));
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    window.localStorage.clear();
    forgetSideMenuCollapsed();
  });

  test("the menus are found: the products', the records' and the instance's", () => {
    expect(MENUS).toEqual(
      expect.arrayContaining([
        "AdminDashboard/src/Pages/Settings/SideMenu.tsx",
        "Dashboard/src/Pages/Alerts/SideMenu.tsx",
        "Dashboard/src/Pages/Kubernetes/View/SideMenu.tsx",
      ]),
    );
    expect(MENUS.length).toBeGreaterThan(100);
  });

  test.each(MENUS)("%s", async (menu: string) => {
    await drawMenu(menu);

    const openEntries: Array<EntryInSight> = entriesInSight().map(readEntry);

    collapse();

    // The pages of the open menu, in its order, and each by its name.
    expect(openEntries.length).toBeGreaterThan(0);
    expect(entriesInSight().map(readEntry)).toEqual(openEntries);

    const entryOfDrawing: Map<string, string> = new Map();
    const problems: Array<string> = [];

    for (const entry of allEntries()) {
      const title: string = entryTitle(entry);
      const drawing: string = iconDrawing(entry);

      if (!drawing) {
        problems.push(`"${title}" has no icon`);
        continue;
      }

      const other: string | undefined = entryOfDrawing.get(drawing);

      if (other) {
        problems.push(`"${other}" and "${title}" have the same icon`);
      }

      entryOfDrawing.set(drawing, title);
    }

    expect(problems).toEqual([]);
  });
});
