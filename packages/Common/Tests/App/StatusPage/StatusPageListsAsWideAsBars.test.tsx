/**
 * @timezone UTC
 */
import "@testing-library/jest-dom";
import { cleanup, render, screen, within } from "@testing-library/react";
import React, { act } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Route from "../../../Types/API/Route";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import Overview from "../../../../App/FeatureSet/StatusPage/src/Pages/Overview/Overview";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";

/*
 * THE LISTS OF A STATUS PAGE ARE AS WIDE AS ITS DAY BARS (#14992).
 *
 * Every day bar is the same whole number of pixels wide, which leaves a few
 * pixels over at both ends of a strip. The whole list takes them, the names
 * and the uptimes as well as the bars and the dates, and so does a list on the
 * same page whose resources draw no strip: the page keeps one left edge. A
 * page that draws no strip at all has nothing to line up with, and keeps its
 * full width.
 *
 * Through the real overview page: these read how many bars each list is told
 * to be as wide as. Where that puts them is measured in Chromium, in
 * packages/E2E/StatusPageTheme/StatusPageDayBars.spec.ts.
 */

const NOW: Date = new Date("2026-11-12T10:00:00.000Z");
const STATUS_PAGE_ID: string = "42000000-0000-4000-8000-000000000001";
const OPERATIONAL_ID: string = "12000000-0000-4000-8000-000000000001";
const PLATFORM_ID: string = "62000000-0000-4000-8000-000000000001";

let mockRespondToRead: () => HTTPResponse<JSONObject> =
  (): HTTPResponse<JSONObject> => {
    throw new Error("mockRespondToRead was not set by the test");
  };

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isLoggedIn: () => {
        return true;
      },
      logout: () => {
        return Promise.resolve();
      },
    },
  };
});

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      get: () => {
        return Promise.resolve(mockRespondToRead());
      },
      getDefaultHeaders: () => {
        return {};
      },
      getFriendlyMessage: (error: { message?: string }) => {
        return error?.message || "Something went wrong";
      },
    },
  };
});

// The real page chrome renders breadcrumbs, which need a router.
jest.mock(
  "../../../../App/FeatureSet/StatusPage/src/Components/Page/Page",
  () => {
    return {
      __esModule: true,
      default: (props: { children: React.ReactNode }) => {
        return <div>{props.children}</div>;
      },
    };
  },
);

function objectId(value: string): { _type: string; value: string } {
  return { _type: "ObjectID", value: value };
}

function resourceJson(data: {
  number: number;
  name: string;
  hasStrip: boolean;
  isInGroup: boolean;
}): JSONObject {
  const suffix: string = String(data.number).padStart(12, "0");

  return {
    _id: `32000000-0000-4000-8000-${suffix}`,
    displayName: data.name,
    showCurrentStatus: true,
    showUptimePercent: data.hasStrip,
    showStatusHistoryChart: data.hasStrip,
    order: data.number,
    monitorId: objectId(`22000000-0000-4000-8000-${suffix}`),
    monitor: {
      _id: `22000000-0000-4000-8000-${suffix}`,
      currentMonitorStatusId: objectId(OPERATIONAL_ID),
    },
    ...(data.isInGroup ? { statusPageGroupId: objectId(PLATFORM_ID) } : {}),
  };
}

// Checkout, on its own, and API in the group Platform.
function serve(data: { checkoutStrip: boolean; apiStrip: boolean }): void {
  const operational: JSONObject = {
    _id: OPERATIONAL_ID,
    name: "Operational",
    color: { _type: "Color", value: "#2ab57d" },
    priority: 1,
    isOperationalState: true,
  };

  const payload: JSONObject = {
    statusPage: {
      _id: STATUS_PAGE_ID,
      defaultBarColor: { _type: "Color", value: "#5F5F5F" },
      downtimeMonitorStatuses: [],
      showOverallUptimePercentOnStatusPage: false,
      showUptimeHistoryInDays: 30,
    },
    resourceGroups: [
      {
        _id: PLATFORM_ID,
        name: "Platform",
        order: 1,
        isExpandedByDefault: true,
        showCurrentStatus: true,
        showUptimePercent: false,
      },
    ],
    statusPageResources: [
      resourceJson({
        number: 1,
        name: "Checkout",
        hasStrip: data.checkoutStrip,
        isInGroup: false,
      }),
      resourceJson({
        number: 2,
        name: "API",
        hasStrip: data.apiStrip,
        isInGroup: true,
      }),
    ],
    monitorStatuses: [operational],
    monitorStatusTimelines: [],
    uptimeDailyAggregate: {
      monitors: [],
      isComplete: true,
      completeFrom: null,
      timezone: "UTC",
    },
    statusPageHistoryChartBarColorRules: [],
    incidentStateTimelines: [],
    scheduledMaintenanceStateTimelines: [],
    scheduledMaintenanceEvents: [],
    scheduledMaintenanceEventsPublicNotes: [],
    activeAnnouncements: [],
    activeIncidents: [],
    activeEpisodes: [],
    incidentPublicNotes: [],
    episodePublicNotes: [],
    episodeStateTimelines: [],
    timelineIncidents: [],
    monitorsInGroup: {},
    monitorGroupCurrentStatuses: {},
    overallStatus: operational,
  };

  mockRespondToRead = (): HTTPResponse<JSONObject> => {
    return new HTTPResponse<JSONObject>(200, payload, {});
  };
}

async function renderOverview(): Promise<void> {
  await act(async () => {
    render(<Overview pageRoute={new Route("/")} onLoadComplete={() => {}} />);
  });
}

// The list a resource is in, by the resource's name.
function listOf(resourceName: string): HTMLElement {
  return screen
    .getByText(resourceName)
    .closest(".day-bars-column") as HTMLElement;
}

function barsWide(list: HTMLElement): number {
  return Number(list.style.getPropertyValue("--day-bars-count"));
}

describe("a status page's lists are as wide as its day bars (#14992)", () => {
  const navigate: typeof Navigation.navigate = Navigation.navigate;

  beforeEach(() => {
    localStorage.clear();
    StatusPageUtil.setStatusPageId(new ObjectID(STATUS_PAGE_ID));
    window.history.replaceState({}, "", "/");
    Navigation.navigate = (): void => {};
    jest.useFakeTimers();
    jest.setSystemTime(NOW);
  });

  afterEach(() => {
    cleanup();
    jest.useRealTimers();
    Navigation.navigate = navigate;
  });

  test("the names, the bars and the dates of a list are in one column, as many bars wide as the strip", async () => {
    serve({ checkoutStrip: true, apiStrip: true });
    await renderOverview();

    for (const name of ["Checkout", "API"]) {
      const list: HTMLElement = listOf(name);
      const bars: Array<HTMLElement> =
        within(list).getAllByTestId("uptime-bar");

      // Thirty days and today.
      expect(bars).toHaveLength(31);
      expect(barsWide(list)).toBe(31);
      expect(within(list).getByTestId("uptime-time-axis")).toBeInTheDocument();
      expect(
        within(list).getByTestId("status-page-resource-header"),
      ).toBeInTheDocument();
    }
  });

  test("a list without strips keeps the page's left edge, beside one that has them", async () => {
    serve({ checkoutStrip: false, apiStrip: true });
    await renderOverview();

    expect(
      within(listOf("Checkout")).queryAllByTestId("uptime-bar"),
    ).toHaveLength(0);
    expect(barsWide(listOf("Checkout"))).toBe(31);
    expect(barsWide(listOf("API"))).toBe(31);
  });

  test("a page without a strip has nothing left over: its lists fill their cards", async () => {
    serve({ checkoutStrip: false, apiStrip: false });
    await renderOverview();

    // One bar as wide as the list leaves nothing over.
    expect(barsWide(listOf("Checkout"))).toBe(1);
    expect(barsWide(listOf("API"))).toBe(1);
  });
});
