import "@testing-library/jest-dom";
import { render, screen, waitFor } from "@testing-library/react";
import React, { act } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AnnouncementDetail from "../../../../App/FeatureSet/StatusPage/src/Pages/Announcement/Detail";
import IncidentDetail from "../../../../App/FeatureSet/StatusPage/src/Pages/Incidents/Detail";
import ScheduledEventDetail from "../../../../App/FeatureSet/StatusPage/src/Pages/ScheduledEvent/Detail";
import Route from "../../../Types/API/Route";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";

const STATUS_PAGE_ID: string = "33333333-3333-4333-8333-333333333333";
const ITEM_ID: string = "44444444-4444-4444-8444-444444444444";

type ReadResponse = HTTPResponse<JSONObject> | HTTPErrorResponse;
type RespondToReadFunction = (url: string) => ReadResponse;

/*
 * Each test swaps this out to describe what the status page API returns for the
 * request the page under test makes.
 */
let mockRespondToRead: RespondToReadFunction = (): ReadResponse => {
  throw new Error("mockRespondToRead was not set by the test");
};

let mockLogoutCallCount: number = 0;

// Logging out hits the network and navigates, neither of which belongs in this test.
jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isLoggedIn: () => {
        return true;
      },
      logout: () => {
        mockLogoutCallCount++;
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
        return Promise.resolve(mockRespondToRead(options.url.toString()));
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

/*
 * The real page chrome renders breadcrumb links, which need a router. None of
 * these tests are about the chrome, so keep it to a plain wrapper.
 */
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

type SuccessResponseFunction = (data: JSONObject) => HTTPResponse<JSONObject>;

const successResponse: SuccessResponseFunction = (
  data: JSONObject,
): HTTPResponse<JSONObject> => {
  return new HTTPResponse<JSONObject>(200, data, {});
};

type ErrorResponseFunction = (
  statusCode: number,
  message: string,
) => HTTPErrorResponse;

const errorResponse: ErrorResponseFunction = (
  statusCode: number,
  message: string,
): HTTPErrorResponse => {
  return new HTTPErrorResponse(statusCode, { message: message }, {});
};

type PageComponent = React.FunctionComponent<{
  pageRoute: Route;
  onLoadComplete: () => void;
}>;

type RenderPageFunction = (
  Component: PageComponent,
) => Promise<ReturnType<typeof render>>;

/*
 * These pages load themselves from an effect, so the render has to be flushed
 * inside act() for the resulting state updates to be settled.
 */
const renderPage: RenderPageFunction = async (
  Component: PageComponent,
): Promise<ReturnType<typeof render>> => {
  let result: ReturnType<typeof render> | null = null;

  await act(async () => {
    result = render(
      <Component
        pageRoute={new Route(`/incidents/${ITEM_ID}`)}
        onLoadComplete={() => {}}
      />,
    );
  });

  return result!;
};

describe("Status page detail pages when the item is not available", () => {
  const navigate: typeof Navigation.navigate = Navigation.navigate;

  beforeEach(() => {
    mockLogoutCallCount = 0;
    localStorage.clear();
    StatusPageUtil.setStatusPageId(new ObjectID(STATUS_PAGE_ID));
    window.history.replaceState({}, "", `/incidents/${ITEM_ID}`);

    // jsdom cannot leave the page, and it logs a noisy error when asked to.
    Navigation.navigate = (): void => {};
  });

  afterEach(() => {
    Navigation.navigate = navigate;
    jest.clearAllMocks();
  });

  test("incident page shows the empty state when neither an incident nor an episode is found", async () => {
    /*
     * This is the production case that hung the page: the incident exists but has
     * no monitors on this status page, so the API filters it out and returns an
     * empty list with a 200.
     */
    mockRespondToRead = (url: string): ReadResponse => {
      if (url.includes("/incidents/")) {
        return successResponse({
          incidents: [],
          incidentPublicNotes: [],
          incidentStateTimelines: [],
          statusPageResources: [],
          monitorsInGroup: {},
        });
      }

      // Most status pages have episodes turned off, so the fallback lookup fails.
      return errorResponse(
        400,
        "Episodes are not enabled on this status page.",
      );
    };

    const { container } = await renderPage(IncidentDetail);

    await waitFor(() => {
      expect(container.querySelector("#item-empty-state")).toBeInTheDocument();
    });

    expect(
      screen.getByText("Check the link, or open this page's Incidents tab."),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("bar-loader")).not.toBeInTheDocument();

    // The episode fallback's error is an implementation detail. It must not leak.
    expect(
      screen.queryByText("Episodes are not enabled on this status page."),
    ).not.toBeInTheDocument();
  });

  test("incident page surfaces the error when the incident lookup itself fails", async () => {
    mockRespondToRead = (): ReadResponse => {
      return errorResponse(403, "This status page is not public.");
    };

    const { container } = await renderPage(IncidentDetail);

    await waitFor(() => {
      expect(
        screen.getByText("This status page is not public."),
      ).toBeInTheDocument();
    });

    expect(
      container.querySelector("#item-empty-state"),
    ).not.toBeInTheDocument();
    expect(screen.queryByTestId("bar-loader")).not.toBeInTheDocument();
  });

  test("incident page logs the user out when the lookup comes back unauthorized", async () => {
    // An expired session has to reach the auth check rather than read as "not found".
    mockRespondToRead = (): ReadResponse => {
      return errorResponse(401, "Not authorized.");
    };

    await renderPage(IncidentDetail);

    await waitFor(() => {
      expect(mockLogoutCallCount).toBeGreaterThan(0);
    });
  });

  test("incident page still renders the incident when one is found", async () => {
    mockRespondToRead = (url: string): ReadResponse => {
      if (url.includes("/incidents/")) {
        return successResponse({
          incidents: [
            {
              _id: ITEM_ID,
              title: "Checkout is degraded",
            },
          ],
          incidentPublicNotes: [],
          incidentStateTimelines: [],
          statusPageResources: [],
          monitorsInGroup: {},
        });
      }

      throw new Error("The episode fallback should not be reached");
    };

    const { container } = await renderPage(IncidentDetail);

    await waitFor(() => {
      expect(screen.getByText("Checkout is degraded")).toBeInTheDocument();
    });

    expect(
      container.querySelector("#item-empty-state"),
    ).not.toBeInTheDocument();
    expect(screen.queryByTestId("bar-loader")).not.toBeInTheDocument();
  });

  test("scheduled maintenance page shows the empty state when the event is not found", async () => {
    mockRespondToRead = (): ReadResponse => {
      return successResponse({
        scheduledMaintenanceEvents: [],
        scheduledMaintenanceEventsPublicNotes: [],
        scheduledMaintenanceStateTimelines: [],
        statusPageResources: [],
        monitorsInGroup: {},
      });
    };

    const { container } = await renderPage(ScheduledEventDetail);

    await waitFor(() => {
      expect(
        container.querySelector("#scheduled-event-empty-state"),
      ).toBeInTheDocument();
    });

    expect(
      screen.getByText("No maintenance event found for this status page."),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("bar-loader")).not.toBeInTheDocument();
  });

  test("announcement page shows the empty state when the announcement is not found", async () => {
    mockRespondToRead = (): ReadResponse => {
      return successResponse({
        announcements: [],
        statusPageResources: [],
        monitorsInGroup: {},
      });
    };

    const { container } = await renderPage(AnnouncementDetail);

    await waitFor(() => {
      expect(
        container.querySelector("#announcement-empty-state"),
      ).toBeInTheDocument();
    });

    expect(
      screen.getByText(
        "Check the link, or open this page's Announcements tab.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("bar-loader")).not.toBeInTheDocument();
  });

  /*
   * The last part of the address goes into the path of the page's own
   * request. Anything but an id there could ask another route, and the page
   * would show its answer as an incident, event or announcement of its own.
   */
  describe.each([
    ["incidents", IncidentDetail, "#item-empty-state"],
    ["scheduled-events", ScheduledEventDetail, "#scheduled-event-empty-state"],
    ["announcements", AnnouncementDetail, "#announcement-empty-state"],
  ])("/%s", (segment: string, Component: PageComponent, emptyState: string) => {
    let reads: Array<string> = [];

    beforeEach(() => {
      reads = [];
      mockRespondToRead = (url: string): ReadResponse => {
        reads.push(url);
        return successResponse({});
      };
    });

    test.each([
      `..%2F..%2Felsewhere%2F${ITEM_ID}`,
      `%2e%2e%2f%2e%2e%2felsewhere%2f${ITEM_ID}`,
      `..%252F..%252Felsewhere%252F${ITEM_ID}`,
      `${ITEM_ID}%2F..%2F..%2F..%2Felsewhere%2F${ITEM_ID}`,
      `${ITEM_ID}%`,
      "latest",
    ])(
      "with %s where the id goes shows the empty state, and sends no request",
      async (crafted: string) => {
        window.history.replaceState({}, "", `/${segment}/${crafted}`);

        const { container } = await renderPage(Component);

        await waitFor(() => {
          expect(container.querySelector(emptyState)).toBeInTheDocument();
        });

        expect(reads).toEqual([]);
        expect(screen.queryByTestId("bar-loader")).not.toBeInTheDocument();
      },
    );

    test.each([
      ["percent-encoded", `%34${ITEM_ID.slice(1)}`],
      ["with a space after it", `${ITEM_ID}%20`],
    ])(
      "with an id written %s still reads that item",
      async (_label: string, written: string) => {
        window.history.replaceState({}, "", `/${segment}/${written}`);

        await renderPage(Component);

        await waitFor(() => {
          expect(reads.length).toBeGreaterThan(0);
        });

        for (const url of reads) {
          expect(url.endsWith(`/${STATUS_PAGE_ID}/${ITEM_ID}`)).toBe(true);
        }
      },
    );
  });
});
