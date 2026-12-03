import React from "react";
import { StyleSheet } from "react-native";
import {
  act,
  render,
  screen,
  fireEvent,
  within,
} from "@testing-library/react-native";
import { describe, test, expect, beforeEach } from "@jest/globals";
import MyOnCallPagesScreen from "./MyOnCallPagesScreen";
import { lightColors } from "../theme/colors";
import { radius, spacing } from "../theme/tokens";
import type { OnCallPageItem } from "../api/types";

const mockNavigate: jest.Mock = jest.fn();
const mockRefetch: jest.Mock = jest.fn();
const mockMarkObserverSeen: jest.Mock = jest.fn(async () => {
  return 1;
});
const mockFetchIncidentStates: jest.Mock = jest.fn(async () => {
  return [
    { _id: "state-ack", name: "Acknowledged", isAcknowledgedState: true },
  ];
});
const mockChangeIncidentState: jest.Mock = jest.fn(async () => {
  return undefined;
});
const mockAckPagesAgain: jest.Mock = jest.fn(async () => {
  return 0;
});
const mockRequestedLimits: number[] = [];
const mockPages: {
  current: {
    pages: OnCallPageItem[];
    isLoading: boolean;
    isFetching?: boolean;
    isError: boolean;
    refetch: jest.Mock;
  };
} = {
  current: {
    pages: [],
    isLoading: false,
    isFetching: false,
    isError: false,
    refetch: mockRefetch,
  },
};

jest.mock("../hooks/useMyOnCallPages", () => {
  return {
    useMyOnCallPages: (options?: { limit?: number }) => {
      mockRequestedLimits.push(options?.limit ?? 25);
      return mockPages.current;
    },
  };
});
jest.mock("../api/onCallObserverPages", () => {
  return {
    markOnCallObserverPagesSeen: (...args: unknown[]) => {
      return mockMarkObserverSeen(...args);
    },
  };
});
jest.mock("../api/incidents", () => {
  return {
    fetchIncidentStates: (...args: unknown[]) => {
      return mockFetchIncidentStates(...args);
    },
    changeIncidentState: (...args: unknown[]) => {
      return mockChangeIncidentState(...args);
    },
  };
});
jest.mock("../api/onCallPassOn", () => {
  return {
    acknowledgeOnCallPagesAgain: (...args: unknown[]) => {
      return mockAckPagesAgain(...args);
    },
  };
});
jest.mock("@react-navigation/native", () => {
  return {
    useNavigation: () => {
      return {
        getParent: () => {
          return { navigate: mockNavigate };
        },
      };
    },
  };
});
jest.mock("../hooks/useHaptics", () => {
  return {
    useHaptics: () => {
      return {
        lightImpact: jest.fn(),
        selectionFeedback: jest.fn(),
      };
    },
  };
});

function page(overrides: Partial<OnCallPageItem> = {}): OnCallPageItem {
  return {
    _id: "page-1",
    projectId: "project-1",
    projectName: "Production",
    createdAt: "2026-09-10T09:00:00Z",
    acknowledgedAt: null,
    status: "Completed",
    triggeredByIncident: null,
    triggeredByAlert: null,
    triggeredByIncidentEpisode: null,
    triggeredByAlertEpisode: null,
    ...overrides,
  };
}

describe("My pages response workflow", () => {
  beforeEach(() => {
    mockNavigate.mockReset();
    mockRefetch.mockReset();
    mockMarkObserverSeen.mockClear();
    mockFetchIncidentStates.mockClear();
    mockChangeIncidentState.mockClear();
    mockAckPagesAgain.mockClear();
    mockRequestedLimits.length = 0;
    mockPages.current = {
      pages: [],
      isLoading: false,
      isFetching: false,
      isError: false,
      refetch: mockRefetch,
    };
  });

  test("defaults to unacknowledged and excludes acknowledged, Passed On, and Error pages from needing a response", async (): Promise<void> => {
    mockPages.current.pages = [
      page({
        _id: "unanswered",
        triggeredByIncident: { _id: "incident", title: "Database unavailable" },
      }),
      page({ _id: "answered", acknowledgedAt: "2026-09-10T09:05:00Z" }),
      page({ _id: "failed", status: "Error" }),
      page({ _id: "escalated", status: "Passed On" }),
    ];
    await render(<MyOnCallPagesScreen />);
    expect(screen.getByText("1 page needs a response")).toBeTruthy();
    // Opens directly on the unacknowledged shortlist without Passed On or Error.
    expect(screen.queryByTestId("page-card-answered")).toBeNull();
    expect(screen.queryByTestId("page-card-failed")).toBeNull();
    expect(screen.queryByTestId("page-card-escalated")).toBeNull();
    expect(screen.getByTestId("page-card-unanswered")).toBeTruthy();
    await fireEvent.press(screen.getByRole("tab", { name: "All (4)" }));
    expect(screen.getByTestId("page-card-answered")).toBeTruthy();
    expect(screen.getByTestId("page-card-failed")).toBeTruthy();
    expect(screen.getByTestId("page-card-escalated")).toBeTruthy();
    await fireEvent.press(
      screen.getByRole("tab", { name: "Unacknowledged (1)" }),
    );
    expect(screen.queryByTestId("page-card-answered")).toBeNull();
  });

  test("supports inline quick Acknowledge for responder pages and I've seen it for observer pages", async (): Promise<void> => {
    mockPages.current.pages = [
      page({
        _id: "responder-1",
        triggeredByIncident: { _id: "inc-99", title: "API latency spike" },
      }),
      page({
        _id: "observer-1",
        isObserverPage: true,
        triggeredByAlert: { _id: "alert-42", title: "CPU high" },
      }),
    ];

    await render(<MyOnCallPagesScreen />);
    await fireEvent.press(screen.getByTestId("page-quick-action-responder-1"));
    expect(mockFetchIncidentStates).toHaveBeenCalledWith("project-1");
    expect(mockChangeIncidentState).toHaveBeenCalledWith(
      "project-1",
      "inc-99",
      "state-ack",
    );
    expect(mockRefetch).toHaveBeenCalled();

    await fireEvent.press(screen.getByRole("tab", { name: "All (2)" }));
    await fireEvent.press(screen.getByTestId("page-quick-action-observer-1"));
    expect(mockMarkObserverSeen).toHaveBeenCalledWith(
      "project-1",
      "alert",
      "alert-42",
    );
  });

  test("paginates beyond 25 pages when Load more pages is tapped", async (): Promise<void> => {
    mockPages.current.pages = Array.from(
      { length: 25 },
      (_unused: unknown, index: number) => {
        return page({
          _id: `page-${index}`,
          triggeredByIncident: {
            _id: `inc-${index}`,
            title: `Incident ${index}`,
          },
        });
      },
    );

    await render(<MyOnCallPagesScreen />);
    expect(mockRequestedLimits[mockRequestedLimits.length - 1]).toBe(25);
    await fireEvent.press(screen.getByTestId("load-more-pages"));
    expect(mockRequestedLimits[mockRequestedLimits.length - 1]).toBe(50);
  });

  test.each([
    {
      field: "triggeredByIncident",
      destination: "IncidentDetail",
      idKey: "incidentId",
      initialView: "incidents",
      initialSegment: "incidents",
    },
    {
      field: "triggeredByAlert",
      destination: "AlertDetail",
      idKey: "alertId",
      initialView: "alerts",
      initialSegment: "alerts",
    },
    {
      field: "triggeredByIncidentEpisode",
      destination: "IncidentEpisodeDetail",
      idKey: "episodeId",
      initialView: "incidents",
      initialSegment: "episodes",
    },
    {
      field: "triggeredByAlertEpisode",
      destination: "AlertEpisodeDetail",
      idKey: "episodeId",
      initialView: "alerts",
      initialSegment: "episodes",
    },
  ])(
    "opens $destination in the correct project and tab while preserving its inbox Back route",
    async ({
      field,
      destination,
      idKey,
      initialView,
      initialSegment,
    }: {
      field: string;
      destination: string;
      idKey: string;
      initialView: string;
      initialSegment: string;
    }): Promise<void> => {
      mockPages.current.pages = [
        page({
          [field]: { _id: "resource-1", title: "Service needs attention" },
        }),
      ];
      await render(<MyOnCallPagesScreen />);
      await fireEvent.press(
        screen.getByRole("button", {
          name: "Service needs attention. Not acknowledged.",
        }),
      );
      expect(mockNavigate).toHaveBeenCalledWith("Inbox", {
        state: {
          stale: true,
          index: 1,
          routes: [
            {
              name: "InboxList",
              params: {
                initialView,
                initialSegment,
                initialFilter: "all",
              },
            },
            {
              name: destination,
              params: { [idKey]: "resource-1", projectId: "project-1" },
            },
          ],
        },
      });
    },
  );

  test("keeps pages without a resource readable without offering broken navigation", async (): Promise<void> => {
    mockPages.current.pages = [page()];
    await render(<MyOnCallPagesScreen />);
    expect(screen.getByText("On-call notification")).toBeTruthy();
    expect(
      screen.queryByRole("button", { name: /On-call notification/ }),
    ).toBeNull();
  });

  test("explains an empty unanswered filter and reserves generous bottom clearance", async (): Promise<void> => {
    mockPages.current.pages = [
      page({ acknowledgedAt: "2026-09-10T09:05:00Z" }),
    ];
    await render(<MyOnCallPagesScreen />);
    expect(
      screen.getByText("Every page in this list has been acknowledged."),
    ).toBeTruthy();
    expect(
      screen.getByTestId("my-pages-scroll").props.contentContainerStyle
        .paddingBottom,
    ).toBeGreaterThanOrEqual(124);
    await fireEvent.press(screen.getByText("Show All Pages"));
    expect(screen.getByTestId("page-card-page-1")).toBeTruthy();
  });

  test("offers retry for a failed read without claiming all pages were answered", async (): Promise<void> => {
    mockPages.current.isError = true;
    await render(<MyOnCallPagesScreen />);
    expect(screen.getByText("Could not load your pages")).toBeTruthy();
    expect(screen.queryByText("All listed pages acknowledged")).toBeNull();
    await fireEvent.press(screen.getByText("Retry"));
    expect(mockRefetch).toHaveBeenCalledTimes(1);
  });

  test("keeps loading and no-notification states distinct", async (): Promise<void> => {
    mockPages.current.isLoading = true;
    const rendered: Awaited<ReturnType<typeof render>> = await render(
      <MyOnCallPagesScreen />,
    );
    expect(screen.queryByText("No pages yet")).toBeNull();
    mockPages.current.isLoading = false;
    await rendered.rerender(<MyOnCallPagesScreen />);
    expect(screen.getByText("No pages yet")).toBeTruthy();
  });
});

describe("Refresh recovery", () => {
  test.each([false, true])(
    "keeps refresh available and visible while pending (error: %s)",
    async (isError: boolean) => {
      let finish: () => void = (): void => {};
      const refresh: jest.Mock = jest.fn(() => {
        return new Promise<void>((resolve: () => void) => {
          finish = resolve;
        });
      });
      mockPages.current = {
        pages: [],
        isLoading: false,
        isError,
        refetch: refresh,
      };
      await render(<MyOnCallPagesScreen />);
      expect(screen.getByText("My pages")).toBeTruthy();
      let request: Promise<void>;
      await act(() => {
        request = screen
          .getByTestId("my-pages-scroll")
          .props.refreshControl.props.onRefresh();
      });
      expect(refresh).toHaveBeenCalledTimes(1);
      expect(
        screen.getByTestId("my-pages-scroll").props.refreshControl.props
          .refreshing,
      ).toBe(true);
      await act(async () => {
        finish();
        await request;
      });
      expect(
        screen.getByTestId("my-pages-scroll").props.refreshControl.props
          .refreshing,
      ).toBe(false);
    },
  );
});

/*
 * An observer's page (oncall/observerPage.ts) only keeps the reader
 * informed: it is in the full list, saying FYI (observer) and whether they
 * have seen it, and never among the pages that need a response.
 */
describe("an observer's page in My pages", () => {
  beforeEach(() => {
    mockNavigate.mockReset();
    mockRefetch.mockReset();
    mockPages.current = {
      pages: [],
      isLoading: false,
      isError: false,
      refetch: mockRefetch,
    };
  });

  test("is listed, saying FYI (observer), and never counted as needing a response", async (): Promise<void> => {
    mockPages.current.pages = [
      page({
        _id: "observer",
        isObserverPage: true,
        triggeredByIncident: { _id: "incident", title: "Checkout down" },
      }),
      page({
        _id: "responder",
        triggeredByIncident: { _id: "incident", title: "Checkout down" },
      }),
    ];

    await render(<MyOnCallPagesScreen />);

    expect(screen.getByText("1 page needs a response")).toBeTruthy();
    // Default unacknowledged view excludes observer pages.
    expect(screen.queryByTestId("page-card-observer")).toBeNull();
    expect(screen.getByTestId("page-card-responder")).toBeTruthy();

    await fireEvent.press(screen.getByRole("tab", { name: "All (2)" }));
    expect(screen.getByTestId("page-card-observer")).toBeTruthy();
    expect(screen.getByTestId("page-observer-observer")).toBeTruthy();
    expect(screen.getByText("FYI (observer)")).toBeTruthy();
    expect(screen.getByText("Not seen yet")).toBeTruthy();
    expect(screen.queryByTestId("page-observer-responder")).toBeNull();
  });

  test("with only observers' pages waiting, nothing needs a response - and the summary does not call them acknowledged", async (): Promise<void> => {
    mockPages.current.pages = [
      page({ _id: "observer", isObserverPage: true }),
      page({ _id: "done", acknowledgedAt: "2026-09-10T09:05:00Z" }),
    ];

    await render(<MyOnCallPagesScreen />);

    const summary: HostElement = screen.getByTestId("pages-summary");
    expect(within(summary).getByText("No pages need a response")).toBeTruthy();
    expect(
      within(summary).queryByText("All listed pages acknowledged"),
    ).toBeNull();
    expect(flatStyle("pages-summary").backgroundColor).toBe(
      lightColors.statusSuccessBg,
    );
    expect(
      screen.getByRole("tab", { name: "Unacknowledged (0)" }),
    ).toBeTruthy();
  });

  test("seen, it says Seen - never Acknowledged", async (): Promise<void> => {
    mockPages.current.pages = [
      page({
        _id: "observer",
        isObserverPage: true,
        acknowledgedAt: "2026-09-10T09:05:00Z",
      }),
    ];

    await render(<MyOnCallPagesScreen />);
    await fireEvent.press(screen.getByRole("tab", { name: "All (1)" }));

    expect(screen.getByText("Seen")).toBeTruthy();
    expect(screen.queryByText("Acknowledged")).toBeNull();
  });

  test("tapped, it opens its record, as any page does", async (): Promise<void> => {
    mockPages.current.pages = [
      page({
        _id: "observer",
        isObserverPage: true,
        triggeredByAlert: { _id: "alert-7", title: "Disk full" },
      }),
    ];

    await render(<MyOnCallPagesScreen />);
    await fireEvent.press(screen.getByRole("tab", { name: "All (1)" }));
    await fireEvent.press(screen.getByTestId("page-card-observer"));

    expect(mockNavigate).toHaveBeenCalledTimes(1);
    expect(JSON.stringify(mockNavigate.mock.calls[0])).toContain("alert-7");
  });
});

/*
 * A page merged into another of theirs about the same record (#8858): two
 * policies paged Ana about one incident, and the second's page of her
 * stands on the first's. One page waits on her, not two.
 */
describe("a page merged into another of theirs in My pages", () => {
  beforeEach(() => {
    mockNavigate.mockReset();
    mockRefetch.mockReset();
    mockPages.current = {
      pages: [],
      isLoading: false,
      isError: false,
      refetch: mockRefetch,
    };
  });

  const INCIDENT: { _id: string; title: string } = {
    _id: "incident",
    title: "Checkout down",
  };

  test("is listed, saying Already paged, and is not counted as needing a response: the page it stands on is", async (): Promise<void> => {
    mockPages.current.pages = [
      page({
        _id: "billing",
        status: "Already Paged",
        statusMessage:
          "Already paged about this by Payments, so not paged again.",
        policyName: "Billing",
        triggeredByIncident: INCIDENT,
      }),
      page({
        _id: "payments",
        status: "Executing",
        policyName: "Payments",
        triggeredByIncident: INCIDENT,
      }),
    ];

    await render(<MyOnCallPagesScreen />);

    expect(screen.getByText("1 page needs a response")).toBeTruthy();
    expect(screen.queryByTestId("page-card-billing")).toBeNull();
    expect(screen.getByTestId("page-card-payments")).toBeTruthy();

    await fireEvent.press(screen.getByRole("tab", { name: "All (2)" }));
    expect(screen.getByTestId("page-card-billing")).toBeTruthy();
    expect(screen.getByText("Already paged")).toBeTruthy();
    expect(
      screen.getByText(
        "Answering your page from Payments answers this one too.",
      ),
    ).toBeTruthy();
  });

  test("with only a merged page waiting, nothing needs a response - and the summary does not call it acknowledged", async (): Promise<void> => {
    mockPages.current.pages = [
      page({ _id: "billing", status: "Already Paged" }),
      page({ _id: "done", acknowledgedAt: "2026-09-10T09:05:00Z" }),
    ];

    await render(<MyOnCallPagesScreen />);

    const summary: HostElement = screen.getByTestId("pages-summary");
    expect(within(summary).getByText("No pages need a response")).toBeTruthy();
    expect(
      within(summary).queryByText("All listed pages acknowledged"),
    ).toBeNull();
  });

  test("once it took the page over, it needs a response like any other", async (): Promise<void> => {
    mockPages.current.pages = [
      page({
        _id: "billing",
        status: "Executing",
        statusMessage:
          "Their page from Payments is over, so this policy pages them now.",
      }),
    ];

    await render(<MyOnCallPagesScreen />);

    expect(screen.getByText("1 page needs a response")).toBeTruthy();
    expect(screen.getByText("Not acknowledged")).toBeTruthy();
  });

  test("tapped, it opens its record, as any page does", async (): Promise<void> => {
    mockPages.current.pages = [
      page({
        _id: "billing",
        status: "Already Paged",
        triggeredByAlert: { _id: "alert-8", title: "Disk full" },
      }),
    ];

    await render(<MyOnCallPagesScreen />);
    await fireEvent.press(screen.getByRole("tab", { name: "All (1)" }));
    await fireEvent.press(screen.getByTestId("page-card-billing"));

    expect(mockNavigate).toHaveBeenCalledTimes(1);
    expect(JSON.stringify(mockNavigate.mock.calls[0])).toContain("alert-8");
  });
});

describe("My pages layout", () => {
  beforeEach(() => {
    mockNavigate.mockReset();
    mockRefetch.mockReset();
    mockPages.current = {
      pages: [],
      isLoading: false,
      isError: false,
      refetch: mockRefetch,
    };
  });

  test("pages waiting on a response turn the summary banner to warning", async (): Promise<void> => {
    mockPages.current.pages = [page({ _id: "open" })];

    await render(<MyOnCallPagesScreen />);

    const summary: HostElement = screen.getByTestId("pages-summary");
    expect(within(summary).getByText("1 page needs a response")).toBeTruthy();
    expect(flatStyle("pages-summary").backgroundColor).toBe(
      lightColors.statusWarningBg,
    );
  });

  test("an all-acknowledged list turns the summary banner to success", async (): Promise<void> => {
    mockPages.current.pages = [
      page({ _id: "done", acknowledgedAt: "2026-09-10T09:05:00Z" }),
    ];

    await render(<MyOnCallPagesScreen />);

    expect(
      within(screen.getByTestId("pages-summary")).getByText(
        "All listed pages acknowledged",
      ),
    ).toBeTruthy();
    expect(flatStyle("pages-summary").backgroundColor).toBe(
      lightColors.statusSuccessBg,
    );
  });

  test("each page is its own card with a status pill, in list order", async (): Promise<void> => {
    mockPages.current.pages = [
      page({ _id: "first", status: "Error" }),
      page({ _id: "second", acknowledgedAt: "2026-09-10T09:05:00Z" }),
    ];

    await render(<MyOnCallPagesScreen />);
    await fireEvent.press(screen.getByRole("tab", { name: "All (2)" }));

    expect(
      within(screen.getByTestId("pages-list"))
        .getAllByTestId(/^page-card-/)
        .map((node: HostElement) => {
          return node.props.testID;
        }),
    ).toEqual(["page-card-first", "page-card-second"]);
    for (const testID of ["page-card-first", "page-card-second"]) {
      const style: Record<string, unknown> = flatStyle(testID);
      expect(style.backgroundColor).toBe(lightColors.backgroundElevated);
      expect(style.borderRadius).toBe(radius.lg);
    }
    expect(flatStyle("page-status-first").backgroundColor).toBe(
      lightColors.statusErrorBg,
    );
    expect(flatStyle("pages-list").gap).toBe(spacing.md);
  });

  test("the empty unacknowledged filter is an 'all caught up' card", async (): Promise<void> => {
    mockPages.current.pages = [
      page({ acknowledgedAt: "2026-09-10T09:05:00Z" }),
    ];

    await render(<MyOnCallPagesScreen />);

    const empty: HostElement = screen.getByTestId("pages-filter-empty");
    expect(within(empty).getByText("All caught up")).toBeTruthy();
    expect(flatStyle("pages-filter-empty").borderRadius).toBe(radius.lg);
  });
});

type HostElement = ReturnType<typeof screen.getByTestId>;

function flatStyle(testID: string): Record<string, unknown> {
  return (StyleSheet.flatten(screen.getByTestId(testID).props.style) ??
    {}) as Record<string, unknown>;
}
