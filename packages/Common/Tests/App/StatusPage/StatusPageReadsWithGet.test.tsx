/**
 * @timezone America/New_York
 */
import "@testing-library/jest-dom";
import { act, cleanup, render } from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AnnouncementDetail from "../../../../App/FeatureSet/StatusPage/src/Pages/Announcement/Detail";
import AnnouncementList from "../../../../App/FeatureSet/StatusPage/src/Pages/Announcement/List";
import IncidentDetail from "../../../../App/FeatureSet/StatusPage/src/Pages/Incidents/Detail";
import IncidentList from "../../../../App/FeatureSet/StatusPage/src/Pages/Incidents/List";
import Overview from "../../../../App/FeatureSet/StatusPage/src/Pages/Overview/Overview";
import ScheduledEventDetail from "../../../../App/FeatureSet/StatusPage/src/Pages/ScheduledEvent/Detail";
import ScheduledEventList from "../../../../App/FeatureSet/StatusPage/src/Pages/ScheduledEvent/List";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";
import Route from "../../../Types/API/Route";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";

/*
 * HOW THE STATUS PAGE APP READS A PAGE: WITH GET (#12391).
 *
 * The overview (the first view, and a refresh a minute or so apart for as
 * long as the page is open), each tab's list and each item's page were all
 * read with POST, which no browser and no cache in front of OneUptime keeps:
 * every visitor of an outage asked OneUptime for each, every time. The
 * server answers each with GET too - a public Cache-Control and an ETag for
 * a page open to everyone, no-store for any other
 * (Tests/Server/API/StatusPagePublicCaching.test.ts).
 *
 * Here, the real pages: each reads with GET, never POST; at the address the
 * server and every cache keep their copy by, with the visitor's zone in the
 * overview's address and nothing in anyone else's; with no body; and with
 * the page's own headers, which a reader of a private page is let in by.
 */

const STATUS_PAGE_ID: string = "12391000-0000-4000-8000-000000000001";
const ITEM_ID: string = "12391000-0000-4000-8000-000000000002";
const API: string = "/status-page-api";

// What the overview's address names: the visitor's zone, and no rows (#12393).
const OVERVIEW_PARAMS: JSONObject = {
  timezone: "America/New_York",
  monitorStatusTimelines: "false",
};

// The headers the app's API sends for this page (Utils/API).
const PAGE_HEADERS: JSONObject = {
  "status-page-id": STATUS_PAGE_ID,
  tenantid: "",
};

interface SentRequest {
  method: "GET" | "POST";
  path: string;
  params: JSONObject | undefined;
  data: unknown;
  headers: unknown;
}

let mockSent: Array<SentRequest> = [];

let mockAnswer: (
  path: string,
) => HTTPResponse<JSONObject> | HTTPErrorResponse = ():
  | HTTPResponse<JSONObject>
  | HTTPErrorResponse => {
  throw new Error("mockAnswer was not set by the test");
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
  type Send = (options: {
    url: { toString: () => string };
    params?: JSONObject;
    data?: unknown;
    headers?: unknown;
  }) => Promise<unknown>;

  const send: (method: "GET" | "POST") => Send = (
    method: "GET" | "POST",
  ): Send => {
    return (options: {
      url: { toString: () => string };
      params?: JSONObject;
      data?: unknown;
      headers?: unknown;
    }): Promise<unknown> => {
      const path: string = new globalThis.URL(options.url.toString()).pathname;

      mockSent.push({
        method,
        path,
        params: options.params,
        data: options.data,
        headers: options.headers,
      });

      return Promise.resolve(mockAnswer(path));
    };
  };

  return {
    __esModule: true,
    default: {
      get: send("GET"),
      post: send("POST"),
      getDefaultHeaders: () => {
        return {
          "status-page-id": "12391000-0000-4000-8000-000000000001",
          tenantid: "",
        };
      },
      getFriendlyMessage: (error: { message?: string }) => {
        return error?.message || "Something went wrong";
      },
    },
  };
});

// The page chrome's breadcrumbs need a router; none of this is about them.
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

function ok(data: JSONObject): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(200, data, {});
}

// A page with nothing on it yet, as the server sends each read of it.
function answerFor(path: string): HTTPResponse<JSONObject> {
  if (path.startsWith(`${API}/overview/`)) {
    return ok({
      statusPage: {
        _id: STATUS_PAGE_ID,
        downtimeMonitorStatuses: [],
        showOverallUptimePercentOnStatusPage: false,
        showUptimeHistoryInDays: 90,
      },
      resourceGroups: [],
      statusPageResources: [],
      monitorStatuses: [],
      monitorStatusTimelines: [],
      statusPageHistoryChartBarColorRules: [],
      incidentStateTimelines: [],
      scheduledMaintenanceStateTimelines: [],
      scheduledMaintenanceStates: [],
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
    });
  }

  if (path.startsWith(`${API}/incidents/`)) {
    return ok({
      incidents: [],
      incidentPublicNotes: [],
      incidentStateTimelines: [],
      incidentStates: [],
      statusPageResources: [],
      monitorsInGroup: {},
    });
  }

  if (path.startsWith(`${API}/episodes/`)) {
    return ok({
      episodes: [],
      episodePublicNotes: [],
      episodeStateTimelines: [],
      incidentStates: [],
      statusPageResources: [],
      monitorsInGroup: {},
    });
  }

  if (path.startsWith(`${API}/announcements/`)) {
    return ok({
      announcements: [],
      statusPageResources: [],
      monitorsInGroup: {},
    });
  }

  return ok({
    scheduledMaintenanceEvents: [],
    scheduledMaintenanceEventsPublicNotes: [],
    scheduledMaintenanceStateTimelines: [],
    scheduledMaintenanceStates: [],
    statusPageResources: [],
    monitorsInGroup: {},
  });
}

type PageComponent = React.FunctionComponent<{
  pageRoute: Route;
  onLoadComplete: () => void;
}>;

async function openPage(Page: PageComponent, at: string): Promise<void> {
  window.history.replaceState({}, "", at);

  await act(async () => {
    render(
      <MemoryRouter initialEntries={[at]}>
        <Page pageRoute={new Route(at)} onLoadComplete={() => {}} />
      </MemoryRouter>,
    );
  });

  await act(async () => {
    await Promise.resolve();
  });
}

function sent(): Array<string> {
  return mockSent.map((request: SentRequest): string => {
    return `${request.method} ${request.path}`;
  });
}

interface PageRead {
  name: string;
  Page: PageComponent;
  at: string;
  reads: Array<string>;
}

const PAGE_READS: Array<PageRead> = [
  {
    name: "the overview",
    Page: Overview as PageComponent,
    at: "/",
    reads: [`${API}/overview/${STATUS_PAGE_ID}`],
  },
  {
    name: "the incidents tab, and its episodes",
    Page: IncidentList as PageComponent,
    at: "/incidents",
    reads: [
      `${API}/incidents/${STATUS_PAGE_ID}`,
      `${API}/episodes/${STATUS_PAGE_ID}`,
    ],
  },
  {
    name: "an incident's page, and the episode it may be instead",
    Page: IncidentDetail as PageComponent,
    at: `/incidents/${ITEM_ID}`,
    reads: [
      `${API}/incidents/${STATUS_PAGE_ID}/${ITEM_ID}`,
      `${API}/episodes/${STATUS_PAGE_ID}/${ITEM_ID}`,
    ],
  },
  {
    name: "the announcements tab",
    Page: AnnouncementList as PageComponent,
    at: "/announcements",
    reads: [`${API}/announcements/${STATUS_PAGE_ID}`],
  },
  {
    name: "an announcement's page",
    Page: AnnouncementDetail as PageComponent,
    at: `/announcements/${ITEM_ID}`,
    reads: [`${API}/announcements/${STATUS_PAGE_ID}/${ITEM_ID}`],
  },
  {
    name: "the scheduled maintenance tab",
    Page: ScheduledEventList as PageComponent,
    at: "/scheduled-events",
    reads: [`${API}/scheduled-maintenance-events/${STATUS_PAGE_ID}`],
  },
  {
    name: "a scheduled maintenance event's page",
    Page: ScheduledEventDetail as PageComponent,
    at: `/scheduled-events/${ITEM_ID}`,
    reads: [`${API}/scheduled-maintenance-events/${STATUS_PAGE_ID}/${ITEM_ID}`],
  },
];

function setDocumentVisibility(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => {
      return state;
    },
  });
}

describe("the status page app reads each page with GET (#12391)", () => {
  const navigate: typeof Navigation.navigate = Navigation.navigate;

  beforeEach(() => {
    mockSent = [];
    mockAnswer = answerFor;
    localStorage.clear();
    StatusPageUtil.setStatusPageId(new ObjectID(STATUS_PAGE_ID));
    Navigation.navigate = (): void => {};
  });

  afterEach(() => {
    cleanup();
    Navigation.navigate = navigate;
    window.history.replaceState({}, "", "/");
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test.each(PAGE_READS)(
    "$name: GET, never POST, at the address the page is kept by, with no body and the page's headers",
    async (pageRead: PageRead) => {
      await openPage(pageRead.Page, pageRead.at);

      expect(sent()).toEqual(
        pageRead.reads.map((path: string): string => {
          return `GET ${path}`;
        }),
      );

      for (const request of mockSent) {
        expect(request.data).toBeUndefined();
        expect(request.headers).toEqual(PAGE_HEADERS);
      }
    },
  );

  test("the overview names the visitor's zone in its address, and that it wants no timeline rows, and nothing else", async () => {
    expect(OneUptimeDate.getCurrentTimezone()).toBe("America/New_York");

    await openPage(Overview as PageComponent, "/");

    /*
     * The same for every visitor in the zone, so one copy serves them all;
     * the rows are left out, as the page draws nothing from them (#12393).
     */
    expect(
      mockSent.map((request: SentRequest): JSONObject | undefined => {
        return request.params;
      }),
    ).toEqual([OVERVIEW_PARAMS]);
  });

  test("a list or an item names nothing in its address: one copy of each for every visitor", async () => {
    for (const pageRead of PAGE_READS) {
      if (pageRead.Page === (Overview as PageComponent)) {
        continue;
      }

      mockSent = [];
      await openPage(pageRead.Page, pageRead.at);
      cleanup();

      expect({
        page: pageRead.name,
        params: mockSent.map((request: SentRequest): unknown => {
          return request.params;
        }),
      }).toEqual({
        page: pageRead.name,
        params: pageRead.reads.map((): undefined => {
          return undefined;
        }),
      });
    }
  });

  test("the overview refreshes itself with GET too, at the same address, every minute or so", async () => {
    jest.useFakeTimers();
    jest.spyOn(Math, "random").mockReturnValue(0);
    setDocumentVisibility("visible");

    await openPage(Overview as PageComponent, "/");

    for (let minute: number = 0; minute < 2; minute++) {
      await act(async () => {
        jest.advanceTimersByTime(61 * 1000);
      });

      await act(async () => {
        await Promise.resolve();
      });
    }

    expect(sent()).toEqual([
      `GET ${API}/overview/${STATUS_PAGE_ID}`,
      `GET ${API}/overview/${STATUS_PAGE_ID}`,
      `GET ${API}/overview/${STATUS_PAGE_ID}`,
    ]);

    for (const request of mockSent) {
      expect(request.params).toEqual(OVERVIEW_PARAMS);
      expect(request.data).toBeUndefined();
    }
  });
});
