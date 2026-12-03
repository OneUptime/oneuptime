import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { act, cleanup } from "@testing-library/react";
import * as React from "react";

/*
 * THE CHANGES WAITING FOR AN OWNER, BESIDE SAVINGS (#12553): a person's
 * Apply on a resource they may not approve, and every saving OneUptime AI
 * proposes, waits on the Savings page for an owner's Approve or Dismiss -
 * and only that page listed them, so nobody knew to look. The Cloud side
 * menu counts them beside Savings, in amber as Data Security's AI counts
 * its proposals: nothing broke, someone is asked. An answer counts again.
 */

const countQueries: Array<{ model: string; query: unknown }> = [];
let waiting: number = 3;

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      count: (data: { modelType: { name: string }; query: unknown }) => {
        countQueries.push({ model: data.modelType.name, query: data.query });
        return Promise.resolve(waiting);
      },
    },
  };
});

import CloudSideMenu, {
  getSavingsWaitingCount,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Cloud/SideMenu";
import CloudSavingsAction from "../../../Models/DatabaseModels/CloudSavingsAction";
import { CloudSavingsActionStatus } from "../../../Types/Cloud/CloudSavingsAction";
import ObjectID from "../../../Types/ObjectID";
import { BadgeType } from "../../../UI/Components/Badge/Badge";
import { PillTone } from "../../../UI/Components/Pill/PillTone";
import { refreshSideMenuCounts } from "../../../UI/Components/SideMenu/SideMenuCountRefresh";
import ProjectUtil from "../../../UI/Utils/Project";
import {
  DESKTOP_WIDTH,
  PROJECT_ID,
  entryTitle,
  goTo,
  renderMenu,
  sectionRoot,
  setViewportWidth,
} from "./SideMenuHarness";

const CLOUD: string = `/dashboard/${PROJECT_ID}/cloud`;

function entryAnchor(section: string, title: string): HTMLAnchorElement {
  const anchor: HTMLAnchorElement | undefined = Array.from(
    sectionRoot(section).querySelectorAll("a"),
  ).find((candidate: HTMLAnchorElement): boolean => {
    return entryTitle(candidate) === title;
  });

  if (!anchor) {
    throw new Error(`No entry "${title}" in section "${section}".`);
  }

  return anchor;
}

function badgeOf(section: string, title: string): HTMLElement | null {
  return entryAnchor(section, title).querySelector("[data-ou-pill]");
}

function badgeTextOf(section: string, title: string): string {
  return (badgeOf(section, title)?.textContent || "").trim();
}

describe("the changes waiting for an owner, beside Savings (#12553)", () => {
  beforeEach(() => {
    setViewportWidth(DESKTOP_WIDTH);
    countQueries.length = 0;
    waiting = 3;
    goTo(`${CLOUD}/costs`);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("counted beside Savings, in amber, and beside nothing else in the menu", async () => {
    await renderMenu(<CloudSideMenu />);

    expect(badgeTextOf("Spend", "Savings")).toBe("3");
    expect(badgeOf("Spend", "Savings")).toHaveAttribute(
      "data-tone",
      PillTone.Warning,
    );

    for (const title of [
      "Costs",
      "Cost Groups",
      "Commitments",
      "Schedules",
      "Budgets",
      "Forecast",
      "Tags",
      "Reports",
    ]) {
      expect({ title, badge: badgeTextOf("Spend", title) }).toEqual({
        title,
        badge: "",
      });
    }
    for (const title of ["Overview", "Accounts", "All Resources", "Connect"]) {
      expect({ title, badge: badgeTextOf("Cloud", title) }).toEqual({
        title,
        badge: "",
      });
    }

    // One count, of this project's changes waiting for approval.
    expect(countQueries).toHaveLength(1);
    expect(countQueries[0]!.model).toBe("CloudSavingsAction");
    expect(
      Object.fromEntries(
        Object.entries(countQueries[0]!.query as Record<string, unknown>).map(
          ([key, value]: [string, unknown]): [string, string] => {
            return [key, String(value)];
          },
        ),
      ),
    ).toEqual({
      projectId: PROJECT_ID,
      status: CloudSavingsActionStatus.Proposed,
    });
  });

  test("nothing waiting: no count at all, not a zero", async () => {
    waiting = 0;
    await renderMenu(<CloudSideMenu />);

    expect(badgeOf("Spend", "Savings")).toBeNull();
    expect(entryAnchor("Spend", "Savings")).toHaveAttribute(
      "href",
      `${CLOUD}/savings`,
    );
  });

  test("an owner's Approve or Dismiss, or another Apply, counts again", async () => {
    await renderMenu(<CloudSideMenu />);

    expect(badgeTextOf("Spend", "Savings")).toBe("3");

    waiting = 2;
    await act(async () => {
      refreshSideMenuCounts();
    });

    expect(badgeTextOf("Spend", "Savings")).toBe("2");
    expect(countQueries).toHaveLength(2);

    // The last one answered: the count goes.
    waiting = 0;
    await act(async () => {
      refreshSideMenuCounts();
    });

    expect(badgeOf("Spend", "Savings")).toBeNull();
  });

  test("the count asks for this project's proposed changes, in amber; with no project open it asks nothing", () => {
    const count: ReturnType<typeof getSavingsWaitingCount> =
      getSavingsWaitingCount();

    expect(count?.modelType).toBe(CloudSavingsAction);
    expect(count?.badgeType).toBe(BadgeType.WARNING);
    expect(
      String((count?.countQuery as Record<string, unknown>)["projectId"]),
    ).toBe(PROJECT_ID);
    expect((count?.countQuery as Record<string, unknown>)["status"]).toBe(
      CloudSavingsActionStatus.Proposed,
    );

    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(null as unknown as ObjectID);

    expect(getSavingsWaitingCount()).toBeUndefined();
  });
});
