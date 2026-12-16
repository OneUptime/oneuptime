/**
 * @timezone UTC
 */
import "@testing-library/jest-dom";
import { MemoryRouter } from "react-router-dom";
import { act, cleanup, render, screen } from "@testing-library/react";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import IncidentList from "../../../../App/FeatureSet/StatusPage/src/Pages/Incidents/List";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";
import Route from "../../../Types/API/Route";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";

/*
 * THE INCIDENTS TAB READS ITS INCIDENTS AND EPISODES AT ONCE (#12505).
 *
 * The tab read the page's incidents, waited for the answer, and only then
 * read its episodes. Neither read needs the other's answer, so every view of
 * the tab waited for two round trips in a row before drawing anything: on a
 * first view, on a private page (answered no-store, kept by no cache) and on
 * a slow connection, a whole round trip more than it needed.
 *
 * Here, the real tab, with an API that holds each read until the test
 * answers it: the tab sends both before either is answered, and draws from
 * both whichever answers first. The episodes read still fails the tab in no
 * case (a page with episodes turned off refuses it), and a refused incidents
 * read still says why, as before.
 */

const STATUS_PAGE_ID: string = "12505000-0000-4000-8000-000000000001";
const INCIDENT_ID: string = "12505000-0000-4000-8000-0000000000b1";
const EPISODE_ID: string = "12505000-0000-4000-8000-0000000000e1";
const MONITOR_ID: string = "12505000-0000-4000-8000-0000000000a1";
const STATE_ID: string = "12505000-0000-4000-8000-0000000000c1";
const STATUS_ID: string = "12505000-0000-4000-8000-0000000000d1";
const API: string = "/status-page-api";

const INCIDENTS_READ: string = `${API}/incidents/${STATUS_PAGE_ID}`;
const EPISODES_READ: string = `${API}/episodes/${STATUS_PAGE_ID}`;

type ReadResponse = HTTPResponse<JSONObject> | HTTPErrorResponse;

// A read the tab sent, held until the test answers it.
interface HeldRead {
  path: string;
  answer: (response: ReadResponse) => void;
  fail: (error: Error) => void;
}

let mockHeldReads: Array<HeldRead> = [];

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
      get: (options: { url: { toString: () => string } }) => {
        return new Promise(
          (
            resolve: (response: unknown) => void,
            reject: (error: Error) => void,
          ) => {
            mockHeldReads.push({
              path: new globalThis.URL(options.url.toString()).pathname,
              answer: resolve,
              fail: reject,
            });
          },
        );
      },
      getDefaultHeaders: () => {
        return {};
      },
      getFriendlyMessage: (error: { message?: string }) => {
        return error?.message || "Something went wrong";
      },
      refreshSession: () => {
        return Promise.resolve(true);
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

function refused(message: string): HTTPErrorResponse {
  return new HTTPErrorResponse(400, { message: message }, {});
}

function dateTime(value: Date): JSONObject {
  return { _type: "DateTime", value: value.toISOString() };
}

function color(value: string): JSONObject {
  return { _type: "Color", value: value };
}

function objectId(value: string): JSONObject {
  return { _type: "ObjectID", value: value };
}

const AN_HOUR_AGO: Date = new Date(Date.now() - 60 * 60 * 1000);

const INVESTIGATING: JSONObject = {
  _id: STATE_ID,
  name: "Investigating",
  color: color("#f59e0b"),
  order: 1,
};

const SEVERITY: JSONObject = {
  name: "Major Incident",
  color: color("#ef4444"),
};

const RESOURCES: Array<JSONObject> = [
  {
    _id: "12505000-0000-4000-8000-0000000000f1",
    displayName: "Storefront",
    showCurrentStatus: true,
    showUptimePercent: false,
    showStatusHistoryChart: true,
    order: 1,
    monitorId: objectId(MONITOR_ID),
    monitor: {
      _id: MONITOR_ID,
      currentMonitorStatusId: objectId(STATUS_ID),
    },
  },
];

const INCIDENTS_ANSWER: JSONObject = {
  historyInDays: 14,
  incidents: [
    {
      _id: INCIDENT_ID,
      title: "Search is slow",
      description: "Search is slow: what we know",
      declaredAt: dateTime(AN_HOUR_AGO),
      createdAt: dateTime(AN_HOUR_AGO),
      currentIncidentState: INVESTIGATING,
      incidentSeverity: SEVERITY,
      monitors: [{ _id: MONITOR_ID }],
    },
  ],
  incidentPublicNotes: [],
  incidentStateTimelines: [],
  incidentStates: [INVESTIGATING],
  statusPageResources: RESOURCES,
  monitorsInGroup: {},
};

const EPISODES_ANSWER: JSONObject = {
  historyInDays: 14,
  episodes: [
    {
      _id: EPISODE_ID,
      title: "Checkout is failing",
      description: "Payments time out.",
      declaredAt: dateTime(AN_HOUR_AGO),
      createdAt: dateTime(AN_HOUR_AGO),
      currentIncidentState: INVESTIGATING,
      incidentSeverity: SEVERITY,
      monitors: [{ _id: MONITOR_ID }],
    },
  ],
  episodePublicNotes: [],
  episodeStateTimelines: [],
  incidentStates: [INVESTIGATING],
  statusPageResources: RESOURCES,
  monitorsInGroup: {},
};

type PageComponent = React.FunctionComponent<{
  pageRoute: Route;
  onLoadComplete: () => void;
}>;

// Lets the tab run as far as it can without an answer.
async function settle(): Promise<void> {
  for (let i: number = 0; i < 5; i++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function openTab(): Promise<void> {
  window.history.replaceState({}, "", "/incidents");

  await act(async () => {
    render(
      <MemoryRouter>
        <IncidentList
          {...({
            pageRoute: new Route("/incidents"),
            onLoadComplete: () => {},
          } as React.ComponentProps<PageComponent>)}
        />
      </MemoryRouter>,
    );
  });

  await settle();
}

function sentReads(): Array<string> {
  return mockHeldReads.map((read: HeldRead): string => {
    return read.path;
  });
}

function heldRead(path: string): HeldRead {
  const read: HeldRead | undefined = mockHeldReads.find(
    (candidate: HeldRead): boolean => {
      return candidate.path === path;
    },
  );

  if (!read) {
    throw new Error(`The tab sent no read of ${path}`);
  }

  return read;
}

async function answer(path: string, response: ReadResponse): Promise<void> {
  heldRead(path).answer(response);
  await settle();
}

async function fail(path: string, error: Error): Promise<void> {
  heldRead(path).fail(error);
  await settle();
}

// The cards' titles, in the order drawn.
function cardTitles(): Array<string> {
  return Array.from(
    document.querySelectorAll(".active-event-box-body-title"),
  ).map((title: Element): string => {
    return (title.textContent || "").trim();
  });
}

describe("the Incidents tab reads its incidents and its episodes at once (#12505)", () => {
  const navigate: typeof Navigation.navigate = Navigation.navigate;

  beforeEach(() => {
    mockHeldReads = [];
    localStorage.clear();
    StatusPageUtil.setStatusPageId(new ObjectID(STATUS_PAGE_ID));
    Navigation.navigate = (): void => {};
  });

  afterEach(() => {
    cleanup();
    Navigation.navigate = navigate;
    window.history.replaceState({}, "", "/");
    jest.restoreAllMocks();
  });

  test("it sends both reads before either is answered", async () => {
    await openTab();

    expect(sentReads()).toEqual([INCIDENTS_READ, EPISODES_READ]);
    expect(cardTitles()).toEqual([]);
  });

  test("it draws from both, whichever is answered first", async () => {
    await openTab();

    await answer(EPISODES_READ, ok(EPISODES_ANSWER));
    expect(cardTitles()).toEqual([]);

    await answer(INCIDENTS_READ, ok(INCIDENTS_ANSWER));
    expect(cardTitles().sort()).toEqual(
      ["Checkout is failing", "Search is slow"].sort(),
    );
    expect(sentReads()).toHaveLength(2);
  });

  test("with the episodes read refused, as on a page with episodes turned off, it draws the page's incidents", async () => {
    await openTab();

    await answer(
      EPISODES_READ,
      refused("Episodes are not enabled on this status page."),
    );
    await answer(INCIDENTS_READ, ok(INCIDENTS_ANSWER));

    expect(cardTitles()).toEqual(["Search is slow"]);
    expect(
      screen.queryByText("Episodes are not enabled on this status page."),
    ).toBeNull();
  });

  test("with the episodes read failing before the incidents are answered, it still draws them", async () => {
    await openTab();

    await fail(EPISODES_READ, new Error("Network Error"));
    await answer(INCIDENTS_READ, ok(INCIDENTS_ANSWER));

    expect(cardTitles()).toEqual(["Search is slow"]);
    expect(screen.queryByText("Network Error")).toBeNull();
  });

  test("with the incidents read refused, it says why, as before, whatever the episodes read answers", async () => {
    await openTab();

    await answer(EPISODES_READ, ok(EPISODES_ANSWER));
    await answer(
      INCIDENTS_READ,
      refused("Incidents are not enabled on this status page."),
    );

    expect(cardTitles()).toEqual([]);
    expect(
      screen.getByText("Incidents are not enabled on this status page."),
    ).toBeInTheDocument();
  });
});
