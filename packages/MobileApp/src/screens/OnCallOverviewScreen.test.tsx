import React from "react";
import { StyleSheet, type StyleProp, type ViewStyle } from "react-native";
import {
  act,
  render,
  screen,
  fireEvent,
  within,
} from "@testing-library/react-native";
import { describe, expect, test, beforeEach } from "@jest/globals";
import OnCallOverviewScreen from "./OnCallOverviewScreen";
import { ListPaneProvider } from "../navigation/paneState";
import { ThemeProvider } from "../theme";
import { darkColors, lightColors } from "../theme/colors";
import { radius } from "../theme/tokens";
import { writeDay } from "../utils/date";
import type { OnCallDutySummary } from "../oncall/duty";
import type { UseMyShiftsResult } from "../hooks/useMyShifts";
import type {
  MyOnCallShift,
  OnCallOverrideItem,
  OnCallShift,
} from "../api/types";

/*
 * The tab a responder opens when they want to know where they stand.
 *
 * What is asserted here is the ORDER of the answers, not the styling: duty
 * status before anything else, the two actions somebody takes from a handset
 * above the fold, then the shifts. And the loading state must not answer the
 * question before it knows - "you're not on call" rendered optimistically is
 * how somebody goes back to sleep.
 */

let mockColorScheme: "light" | "dark" = "light";

jest.mock("react-native/Libraries/Utilities/useColorScheme", () => {
  return {
    __esModule: true,
    default: (): "light" | "dark" => {
      return mockColorScheme;
    },
  };
});

const mockDuty: {
  current: {
    summary: OnCallDutySummary;
    assignmentsByProject: [];
    schedules: [];
    isLoading: boolean;
    isError: boolean;
    refetch: () => Promise<void>;
  };
} = {
  current: {
    summary: emptySummary(),
    assignmentsByProject: [],
    schedules: [],
    isLoading: false,
    isError: false,
    refetch: async (): Promise<void> => {
      return undefined;
    },
  },
};

const mockOverrides: { current: { active: OnCallOverrideItem[] } } = {
  current: { active: [] },
};
const mockRefetchOverrides: jest.Mock = jest.fn();

const mockNavigate: { calls: Array<[string, unknown]> } = { calls: [] };

const mockMyShifts: { current: UseMyShiftsResult } = {
  current: emptyMyShifts(),
};
const mockMyShiftsDaysAhead: number[] = [];

const mockCalendarFeed: {
  current: { isAvailable: boolean; isChecking: boolean };
} = { current: { isAvailable: true, isChecking: false } };

function emptyMyShifts(
  overrides: Partial<UseMyShiftsResult> = {},
): UseMyShiftsResult {
  return {
    shifts: [],
    truncated: false,
    isLoading: false,
    isError: false,
    isUnsupported: false,
    isSuccess: true,
    window: {
      from: new Date(2026, 2, 3, 12, 0),
      to: new Date(2026, 2, 17, 12, 0),
    },
    refetch: async (): Promise<void> => {
      return undefined;
    },
    ...overrides,
  };
}

function myShift(overrides: Partial<MyOnCallShift> = {}): MyOnCallShift {
  return {
    shiftKey: "schedule-1:1",
    contentHash: "h",
    projectId: "project-1",
    projectName: "Acme",
    scheduleId: "schedule-1",
    scheduleName: "Primary",
    scheduleTimezone: null,
    userId: "user-me",
    userName: "Ada",
    start: new Date(2026, 2, 4, 9, 0).toISOString(),
    end: new Date(2026, 2, 4, 17, 0).toISOString(),
    coverageSeconds: 8 * 3600,
    policies: [],
    isPast: false,
    lastModifiedAt: new Date(2026, 2, 1).toISOString(),
    shiftConfigVersion: 1,
    ...overrides,
  };
}

function emptySummary(): OnCallDutySummary {
  return {
    isOnCall: false,
    activeShifts: [],
    upcomingShifts: [],
    nextHandoffAt: null,
    nextShiftStartsAt: null,
    standingAssignmentCount: 0,
    scheduleAssignmentCount: 0,
  };
}

function shift(overrides: Partial<OnCallShift> = {}): OnCallShift {
  return {
    scheduleId: "schedule-1",
    scheduleName: "Primary",
    projectId: "project-1",
    projectName: "Acme",
    status: "active",
    startsAt: null,
    endsAt: null,
    ...overrides,
  };
}

jest.mock("@react-navigation/native", () => {
  return {
    useNavigation: () => {
      return {
        navigate: (route: string, params: unknown) => {
          mockNavigate.calls.push([route, params]);
        },
      };
    },
  };
});

jest.mock("../hooks/useOnCallDuty", () => {
  return {
    useOnCallDuty: () => {
      return mockDuty.current;
    },
  };
});

jest.mock("../hooks/useOnCallOverrides", () => {
  return {
    useOnCallOverrides: () => {
      return {
        active: mockOverrides.current.active,
        upcoming: [],
        past: [],
        isLoading: false,
        isError: false,
        refetch: mockRefetchOverrides,
        createOverride: jest.fn(),
        isCreating: false,
        cancelOverride: jest.fn(),
        isCancelling: false,
      };
    },
  };
});

jest.mock("../hooks/useMyShifts", () => {
  return {
    useMyShifts: (options?: { daysAhead?: number }) => {
      mockMyShiftsDaysAhead.push(options?.daysAhead ?? 14);
      return mockMyShifts.current;
    },
  };
});

jest.mock("../hooks/useOnCallCalendarFeedAvailability", () => {
  return {
    useOnCallCalendarFeedAvailability: () => {
      return mockCalendarFeed.current;
    },
  };
});

jest.mock("../hooks/useNow", () => {
  return {
    useNow: () => {
      return new Date(2026, 2, 3, 12, 0, 0, 0).getTime();
    },
  };
});

jest.mock("../hooks/useHaptics", () => {
  return {
    useHaptics: () => {
      return {
        successFeedback: jest.fn(),
        errorFeedback: jest.fn(),
        lightImpact: jest.fn(),
        mediumImpact: jest.fn(),
        selectionFeedback: jest.fn(),
      };
    },
  };
});

function override(id: string): OnCallOverrideItem {
  return {
    _id: id,
    projectId: "project-1",
    projectName: "Acme",
    overrideUser: { _id: "user-me", name: "Ada" },
    routeAlertsToUser: { _id: "user-2", name: "Priya" },
    onCallDutyPolicy: null,
    startsAt: new Date(2026, 2, 3, 9, 0).toISOString(),
    endsAt: new Date(2026, 2, 3, 18, 0).toISOString(),
    createdAt: new Date(2026, 2, 3, 8, 0).toISOString(),
  };
}

describe("OnCallOverviewScreen", () => {
  beforeEach(() => {
    mockDuty.current = {
      summary: emptySummary(),
      assignmentsByProject: [],
      schedules: [],
      isLoading: false,
      isError: false,
      refetch: async (): Promise<void> => {
        return undefined;
      },
    };
    mockOverrides.current = { active: [] };
    mockNavigate.calls = [];
    mockMyShifts.current = emptyMyShifts();
    mockCalendarFeed.current = { isAvailable: true, isChecking: false };
  });

  test("leads with the duty status card", async (): Promise<void> => {
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: true,
      nextHandoffAt: new Date(2026, 2, 3, 18, 0).toISOString(),
      scheduleAssignmentCount: 1,
    };

    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("oncall-status-card")).toBeTruthy();
    expect(screen.getByText("Handoff in 6h")).toBeTruthy();
  });

  test("keeps the final navigation actions clear of the bottom bar", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);
    expect(
      screen.getByTestId("oncall-overview-scroll").props.contentContainerStyle
        .paddingBottom,
    ).toBeGreaterThanOrEqual(124);
    await fireEvent.press(screen.getByTestId("row-pages"));
    expect(mockNavigate.calls).toContainEqual(["MyOnCallPages", undefined]);
  });

  test("offers cover and roster as one-tap actions", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    await fireEvent.press(screen.getByTestId("quick-action-cover"));
    expect(mockNavigate.calls[0]?.[0]).toBe("CreateOnCallOverride");

    await fireEvent.press(screen.getByTestId("quick-action-roster"));
    expect(mockNavigate.calls[1]?.[0]).toBe("WhoIsOnCall");
  });

  test("lists active shifts before upcoming ones", async (): Promise<void> => {
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: true,
      activeShifts: [
        shift({
          scheduleId: "s-active",
          endsAt: new Date(2026, 2, 3, 18, 0).toISOString(),
        }),
      ],
      upcomingShifts: [
        shift({
          scheduleId: "s-next",
          status: "upcoming",
          startsAt: new Date(2026, 2, 10, 9, 0).toISOString(),
        }),
      ],
    };

    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("shift-card-s-active-active")).toBeTruthy();
    expect(screen.getByTestId("shift-card-s-next-upcoming")).toBeTruthy();
  });

  test("says plainly when there are no shifts at all", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    expect(
      screen.getByText(/No current or upcoming roster shifts/),
    ).toBeTruthy();
  });

  test("explains a standing assignment rather than showing it as a shift", async (): Promise<void> => {
    /*
     * A direct escalation assignment has no window. Rendering it in the shift
     * list would put a card on screen with no times on it and no way to tell
     * why.
     */
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: true,
      standingAssignmentCount: 1,
    };

    await render(<OnCallOverviewScreen />);

    expect(
      screen.getByText(/1 escalation rule pages you directly/),
    ).toBeTruthy();
  });

  test("surfaces an override that is in force right now", async (): Promise<void> => {
    /*
     * Someone whose pages are being routed away needs to know that BEFORE they
     * conclude from a quiet phone that nothing is wrong.
     */
    mockOverrides.current = { active: [override("override-1")] };

    await render(<OnCallOverviewScreen />);

    expect(screen.getByText("1 override is in effect right now")).toBeTruthy();

    await fireEvent.press(screen.getByTestId("active-override-banner"));
    expect(mockNavigate.calls[0]?.[0]).toBe("OnCallOverrides");
  });

  test("hides the override banner when nothing is in effect", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    expect(screen.queryByTestId("active-override-banner")).toBeNull();
  });

  test("does not answer the duty question while it is still loading", async (): Promise<void> => {
    mockDuty.current.isLoading = true;

    await render(<OnCallOverviewScreen />);

    /*
     * The hero holds its place in a "checking" state, so the layout does not
     * jump - but it must not say anything about duty yet.
     */
    expect(screen.queryByText("You're not on call")).toBeNull();
    const card: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("oncall-status-card");
    expect(within(card).queryByText("Off call")).toBeNull();
    expect(within(card).queryByText("On call")).toBeNull();
    expect(screen.getByTestId("oncall-status-card")).toHaveTextContent(
      /Checking your duty status/,
    );
    expect(screen.getByText("Checking")).toBeTruthy();
    expect(screen.queryByTestId("row-pages")).toBeNull();
  });

  test("offers a retry when the duty read fails", async (): Promise<void> => {
    mockDuty.current.isError = true;

    await render(<OnCallOverviewScreen />);

    expect(screen.getByText("Could not load your on-call status")).toBeTruthy();
    expect(screen.getByText("Retry")).toBeTruthy();
  });

  test("a failed duty read is never shown as off call or as an empty roster", async (): Promise<void> => {
    const refetchDuty: jest.Mock = jest.fn(async (): Promise<void> => {
      return undefined;
    });
    mockDuty.current.isError = true;
    mockDuty.current.refetch = refetchDuty;

    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("oncall-status-card")).toHaveTextContent(
      /Status unknown/,
    );
    expect(screen.queryByText("You're not on call")).toBeNull();
    expect(screen.queryByText("Off call")).toBeNull();
    expect(
      screen.queryByText(/No current or upcoming roster shifts/),
    ).toBeNull();
    expect(screen.queryByTestId("quick-action-cover")).toBeNull();

    await fireEvent.press(screen.getByRole("button", { name: "Retry" }));
    expect(refetchDuty).toHaveBeenCalledTimes(1);
  });

  test("routes to the policy list, overrides and page history", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    await fireEvent.press(screen.getByTestId("row-policies"));
    await fireEvent.press(screen.getByTestId("row-overrides"));
    await fireEvent.press(screen.getByTestId("row-pages"));

    expect(
      mockNavigate.calls.map((call: [string, unknown]) => {
        return call[0];
      }),
    ).toEqual(["OnCallList", "OnCallOverrides", "MyOnCallPages"]);
  });
});

/*
 * ---------------------------------------------------------------------------
 * "Your shifts" from the server, and the calendar row.
 *
 * The server's materialized list wins when it produced anything; the
 * roster-derived list is the fallback for every way the server can fail to
 * answer - an old version (404), the render cap (503), an outage - AND for an
 * empty answer, because the roster looks further ahead than the fortnight
 * asked for and can still hold a "next up".
 * ---------------------------------------------------------------------------
 */

describe("OnCallOverviewScreen your shifts (server list)", () => {
  beforeEach(() => {
    mockDuty.current = {
      summary: emptySummary(),
      assignmentsByProject: [],
      schedules: [],
      isLoading: false,
      isError: false,
      refetch: async (): Promise<void> => {
        return undefined;
      },
    };
    mockOverrides.current = { active: [] };
    mockNavigate.calls = [];
    mockMyShifts.current = emptyMyShifts();
    mockCalendarFeed.current = { isAvailable: true, isChecking: false };
  });

  test("groups the server's shifts by day", async (): Promise<void> => {
    mockMyShifts.current = emptyMyShifts({
      shifts: [
        myShift({
          shiftKey: "later",
          start: new Date(2026, 2, 5, 9, 0).toISOString(),
          end: new Date(2026, 2, 5, 17, 0).toISOString(),
        }),
        myShift({
          shiftKey: "today",
          start: new Date(2026, 2, 3, 13, 0).toISOString(),
          end: new Date(2026, 2, 3, 17, 0).toISOString(),
        }),
        myShift({ shiftKey: "tomorrow" }),
      ],
    });

    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("my-shifts-list")).toBeTruthy();
    expect(screen.getByText("Today")).toBeTruthy();
    expect(screen.getByText("Tomorrow")).toBeTruthy();
    // A day further out is its weekday and date, in the phone's language (#8232).
    expect(screen.getByText(writeDay(new Date(2026, 2, 5)))).toBeTruthy();
    expect(screen.getByTestId("my-shift-card-today")).toBeTruthy();
    expect(screen.getByTestId("my-shift-card-tomorrow")).toBeTruthy();
    expect(screen.getByTestId("my-shift-card-later")).toBeTruthy();

    /* Day order, not arrival order. */
    expect(
      screen
        .getAllByTestId(/^shift-day-/)
        .map((node: { props: { testID?: string } }) => {
          return node.props.testID;
        }),
    ).toEqual([
      "shift-day-2026-03-03",
      "shift-day-2026-03-04",
      "shift-day-2026-03-05",
    ]);
  });

  test("the server list replaces the roster-derived cards", async (): Promise<void> => {
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: true,
      activeShifts: [shift({ scheduleId: "s-active" })],
    };
    mockMyShifts.current = emptyMyShifts({ shifts: [myShift()] });

    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("my-shift-card-schedule-1:1")).toBeTruthy();
    expect(screen.queryByTestId("shift-card-s-active-active")).toBeNull();

    /* The status card still comes from the roster; nothing changes above the fold. */
    expect(screen.getByTestId("oncall-status-card")).toBeTruthy();
  });

  test("shows who a shift is covered for", async (): Promise<void> => {
    mockMyShifts.current = emptyMyShifts({
      shifts: [
        myShift({
          override: {
            originalUserId: "user-2",
            originalUserName: "Priya Rao",
            overrideStartsAt: "",
            overrideEndsAt: "",
          },
        }),
      ],
    });

    await render(<OnCallOverviewScreen />);

    expect(screen.getByText("Covering for Priya Rao")).toBeTruthy();
  });

  test("'Get cover' opens the override sheet prefilled with the shift", async (): Promise<void> => {
    const start: string = new Date(2026, 2, 4, 9, 0).toISOString();
    const end: string = new Date(2026, 2, 4, 17, 0).toISOString();

    mockMyShifts.current = emptyMyShifts({
      shifts: [myShift({ start, end })],
    });

    await render(<OnCallOverviewScreen />);

    await fireEvent.press(screen.getByTestId("get-cover-schedule-1:1"));

    expect(mockNavigate.calls).toEqual([
      [
        "CreateOnCallOverride",
        {
          projectId: "project-1",
          scheduleId: "schedule-1",
          scheduleName: "Primary",
          startsAt: start,
          endsAt: end,
        },
      ],
    ]);
  });

  test("'Get cover' on a policy-variant shift carries the policy", async (): Promise<void> => {
    mockMyShifts.current = emptyMyShifts({
      shifts: [
        myShift({
          policyVariantOf: {
            policyId: "policy-1",
            policyName: "Database",
            globalUserId: "user-2",
          },
        }),
      ],
    });

    await render(<OnCallOverviewScreen />);

    await fireEvent.press(screen.getByTestId("get-cover-schedule-1:1"));

    expect((mockNavigate.calls[0]?.[1] as { policyId?: string }).policyId).toBe(
      "policy-1",
    );
  });

  test("falls back to the roster-derived list when the server cannot answer", async (): Promise<void> => {
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: true,
      activeShifts: [shift({ scheduleId: "s-active" })],
      upcomingShifts: [shift({ scheduleId: "s-next", status: "upcoming" })],
    };
    mockMyShifts.current = emptyMyShifts({
      shifts: [],
      isError: true,
      isSuccess: false,
    });

    await render(<OnCallOverviewScreen />);

    expect(screen.queryByTestId("my-shifts-list")).toBeNull();
    expect(screen.getByTestId("shift-card-s-active-active")).toBeTruthy();
    expect(screen.getByTestId("shift-card-s-next-upcoming")).toBeTruthy();
  });

  test("falls back to the roster-derived list on an older server", async (): Promise<void> => {
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: true,
      activeShifts: [shift({ scheduleId: "s-active" })],
    };
    mockMyShifts.current = emptyMyShifts({
      isError: true,
      isUnsupported: true,
      isSuccess: false,
    });

    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("shift-card-s-active-active")).toBeTruthy();
  });

  test("falls back to the roster-derived list when the server answers with nothing", async (): Promise<void> => {
    /*
     * The roster's "next" can lie beyond the fortnight the server was asked
     * for; an empty fortnight must not hide it.
     */
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: false,
      upcomingShifts: [
        shift({
          scheduleId: "s-far",
          status: "upcoming",
          startsAt: new Date(2026, 3, 1, 9, 0).toISOString(),
        }),
      ],
    };
    mockMyShifts.current = emptyMyShifts({ shifts: [] });

    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("shift-card-s-far-upcoming")).toBeTruthy();
  });

  test("keeps the empty-roster message when neither source has anything", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    expect(
      screen.getByText(/No current or upcoming roster shifts/),
    ).toBeTruthy();
  });

  test("says when the server had to cut the list short", async (): Promise<void> => {
    mockMyShifts.current = emptyMyShifts({
      shifts: [myShift()],
      truncated: true,
    });

    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("my-shifts-truncated")).toBeTruthy();
  });

  test("standing assignments keep their own section", async (): Promise<void> => {
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: true,
      standingAssignmentCount: 2,
    };
    mockMyShifts.current = emptyMyShifts({ shifts: [myShift()] });

    await render(<OnCallOverviewScreen />);

    expect(
      screen.getByText(/2 escalation rules page you directly/),
    ).toBeTruthy();
    expect(screen.getByTestId("my-shift-card-schedule-1:1")).toBeTruthy();
  });
});

describe("OnCallOverviewScreen calendar row", () => {
  beforeEach(() => {
    mockDuty.current = {
      summary: emptySummary(),
      assignmentsByProject: [],
      schedules: [],
      isLoading: false,
      isError: false,
      refetch: async (): Promise<void> => {
        return undefined;
      },
    };
    mockOverrides.current = { active: [] };
    mockNavigate.calls = [];
    mockMyShifts.current = emptyMyShifts();
    mockCalendarFeed.current = { isAvailable: true, isChecking: false };
  });

  test("offers 'Add shifts to my calendar' and routes to the feed screen", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    await fireEvent.press(screen.getByTestId("row-calendar"));

    expect(mockNavigate.calls).toEqual([["OnCallCalendarFeed", undefined]]);
  });

  test("hides the row when the server predates calendar feeds", async (): Promise<void> => {
    mockCalendarFeed.current = { isAvailable: false, isChecking: false };

    await render(<OnCallOverviewScreen />);

    expect(screen.queryByTestId("row-calendar")).toBeNull();

    /* The rest of the "More" list is untouched. */
    expect(screen.getByTestId("row-policies")).toBeTruthy();
    expect(screen.getByTestId("row-overrides")).toBeTruthy();
    expect(screen.getByTestId("row-pages")).toBeTruthy();
  });

  test("shows the row while availability is still being checked", async (): Promise<void> => {
    mockCalendarFeed.current = { isAvailable: true, isChecking: true };

    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("row-calendar")).toBeTruthy();
  });
});

describe("The overview beside its detail pane, on a wide window", () => {
  /*
   * The overview stays on the left and what it opens appears on the right.
   * Whatever is open there is marked where it was opened from, and the rows
   * and tiles lose their forward chevrons.
   */
  beforeEach(() => {
    mockDuty.current = {
      summary: emptySummary(),
      assignmentsByProject: [],
      schedules: [],
      isLoading: false,
      isError: false,
      refetch: async (): Promise<void> => {
        return undefined;
      },
    };
    mockOverrides.current = { active: [] };
    mockNavigate.calls = [];
    mockMyShifts.current = emptyMyShifts();
    mockCalendarFeed.current = { isAvailable: true, isChecking: false };
  });

  function besideDetail(name: string | null): React.JSX.Element {
    return (
      <ListPaneProvider selection={name ? { name } : null}>
        <OnCallOverviewScreen />
      </ListPaneProvider>
    );
  }

  test.each([
    ["WhoIsOnCall", "quick-action-roster"],
    ["MyOnCallPages", "row-pages"],
    ["OnCallList", "row-policies"],
    ["OnCallOverrides", "row-overrides"],
    ["OnCallCalendarFeed", "row-calendar"],
  ])(
    "with %s open on the right, %s is the one marked",
    async (routeName: string, testID: string): Promise<void> => {
      await render(besideDetail(routeName));

      for (const candidate of [
        "quick-action-roster",
        "row-pages",
        "row-policies",
        "row-overrides",
        "row-calendar",
      ]) {
        if (candidate === testID) {
          expect(screen.getByTestId(candidate)).toBeSelected();
        } else {
          expect(screen.getByTestId(candidate)).not.toBeSelected();
        }
      }
    },
  );

  test("the cover sheet is never marked: it opens over the pane, not in it", async (): Promise<void> => {
    await render(besideDetail("CreateOnCallOverride"));

    expect(screen.getByTestId("quick-action-cover")).not.toBeSelected();
  });

  test("on a phone nothing is marked", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("row-pages")).not.toBeSelected();
    expect(screen.getByTestId("quick-action-roster")).not.toBeSelected();
  });

  test("opening from the overview still navigates as before", async (): Promise<void> => {
    await render(besideDetail(null));

    await fireEvent.press(screen.getByTestId("quick-action-roster"));
    await fireEvent.press(screen.getByTestId("row-pages"));

    expect(mockNavigate.calls).toEqual([
      ["WhoIsOnCall", undefined],
      ["MyOnCallPages", undefined],
    ]);
  });
});

describe("Overview refresh recovery", () => {
  test.each([false, true])(
    "retries every source and keeps feedback until all finish (error: %s)",
    async (isError: boolean) => {
      let finishShifts: () => void = (): void => {};
      const refreshShifts: jest.Mock = jest.fn(() => {
        return new Promise<void>((resolve: () => void) => {
          finishShifts = resolve;
        });
      });
      const refreshDuty: jest.Mock = jest
        .fn()
        .mockRejectedValue(new Error("Status unavailable"));
      mockRefetchOverrides.mockReset();
      mockRefetchOverrides.mockResolvedValue(undefined);
      mockOverrides.current = { active: [] };
      mockDuty.current = {
        summary: emptySummary(),
        assignmentsByProject: [],
        schedules: [],
        isLoading: false,
        isError,
        refetch: refreshDuty,
      };
      mockMyShifts.current = emptyMyShifts({ refetch: refreshShifts });
      await render(<OnCallOverviewScreen />);
      let request: Promise<void>;
      await act(() => {
        request = screen
          .getByTestId("oncall-overview-scroll")
          .props.refreshControl.props.onRefresh();
      });
      expect(refreshDuty).toHaveBeenCalledTimes(1);
      expect(mockRefetchOverrides).toHaveBeenCalledTimes(1);
      expect(refreshShifts).toHaveBeenCalledTimes(1);
      expect(
        screen.getByTestId("oncall-overview-scroll").props.refreshControl.props
          .refreshing,
      ).toBe(true);
      await act(async () => {
        finishShifts();
        await request;
      });
      expect(
        screen.getByTestId("oncall-overview-scroll").props.refreshControl.props
          .refreshing,
      ).toBe(false);
    },
  );
});

/*
 * ---------------------------------------------------------------------------
 * Surfaces.
 *
 * "Pages sent to me" used to be a full-bleed white strip that looked like it
 * belonged to another app. It is now a row in a rounded list group like every
 * other navigation row, and the cards keep their surface in both themes.
 * ---------------------------------------------------------------------------
 */

describe("OnCallOverviewScreen surfaces", () => {
  beforeEach(() => {
    mockDuty.current = {
      summary: emptySummary(),
      assignmentsByProject: [],
      schedules: [],
      isLoading: false,
      isError: false,
      refetch: async (): Promise<void> => {
        return undefined;
      },
    };
    mockOverrides.current = { active: [] };
    mockNavigate.calls = [];
    mockMyShifts.current = emptyMyShifts();
    mockCalendarFeed.current = { isAvailable: true, isChecking: false };
    mockColorScheme = "light";
  });

  test("'Pages sent to me' is a named row inside a rounded list group", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    const row: HostElement = screen.getByRole("button", {
      name: "Pages sent to me",
    });
    expect(row.props.testID).toBe("row-pages");
    expect(row.props.accessibilityHint).toBe("Your recent response requests");

    const surface: Record<string, unknown> = firstChildStyle("pages-group");
    expect(surface.backgroundColor).toBe(lightColors.backgroundElevated);
    expect(surface.borderRadius).toBe(radius.lg);
    expect(surface.borderColor).toBe(lightColors.borderSubtle);

    await fireEvent.press(row);
    expect(mockNavigate.calls).toEqual([["MyOnCallPages", undefined]]);
  });

  test("the manage rows share one rounded group and keep their order", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    const surface: Record<string, unknown> = firstChildStyle(
      "manage-oncall-group",
    );
    expect(surface.backgroundColor).toBe(lightColors.backgroundElevated);
    expect(surface.borderRadius).toBe(radius.lg);

    expect(
      screen.getByRole("button", { name: "My on-call policies" }).props
        .accessibilityHint,
    ).toBe("0 active assignments");
    expect(
      screen.getByRole("button", { name: "Coverage & overrides" }),
    ).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Add shifts to my calendar" }),
    ).toBeTruthy();
  });

  test("counts policy assignments in the policies row", async (): Promise<void> => {
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: true,
      standingAssignmentCount: 1,
    };

    await render(<OnCallOverviewScreen />);

    expect(screen.getByText("1 active assignment")).toBeTruthy();
  });

  test("quick action tiles keep their card surface and a comfortable target", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    for (const testID of ["quick-action-cover", "quick-action-roster"]) {
      const style: Record<string, unknown> = flatStyle(testID);
      expect(style.backgroundColor).toBe(lightColors.backgroundElevated);
      expect(style.borderRadius).toBe(radius.lg);
      expect(style.minHeight as number).toBeGreaterThanOrEqual(48);
    }

    expect(
      screen.getByRole("button", { name: "Cover for me. Arrange a handoff" }),
    ).toBeTruthy();
    expect(
      screen.getByRole("button", {
        name: "Who's on call. See the team roster",
      }),
    ).toBeTruthy();
  });

  test("the override banner is one labelled, tinted button", async (): Promise<void> => {
    mockOverrides.current = {
      active: [override("override-1"), override("override-2")],
    };

    await render(<OnCallOverviewScreen />);

    const banner: HostElement = screen.getByRole("button", {
      name: "2 overrides in effect. Tap to review.",
    });
    expect(banner.props.testID).toBe("active-override-banner");
    expect(flatStyle("active-override-banner").backgroundColor).toBe(
      lightColors.statusInfoBg,
    );
    expect(
      screen.getByText("2 overrides are in effect right now"),
    ).toBeTruthy();
  });

  test("an empty roster is explained on an outlined card", async (): Promise<void> => {
    await render(<OnCallOverviewScreen />);

    const style: Record<string, unknown> = flatStyle("no-shifts-card");
    expect(style.backgroundColor).toBe(lightColors.backgroundElevated);
    expect(style.borderRadius).toBe(radius.lg);
    expect(screen.getByText("Nothing scheduled")).toBeTruthy();
  });

  test("standing assignments sit on a card with their count", async (): Promise<void> => {
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: true,
      standingAssignmentCount: 3,
    };

    await render(<OnCallOverviewScreen />);

    expect(flatStyle("standing-assignments-card").borderRadius).toBe(radius.lg);
    expect(screen.getByText("3")).toBeTruthy();
  });

  test("uses the dark palette end to end without hex-alpha colours", async (): Promise<void> => {
    mockColorScheme = "dark";
    mockDuty.current.summary = {
      ...emptySummary(),
      isOnCall: true,
      nextHandoffAt: new Date(2026, 2, 3, 18, 0).toISOString(),
      activeShifts: [
        shift({ endsAt: new Date(2026, 2, 3, 18, 0).toISOString() }),
      ],
      standingAssignmentCount: 1,
    };
    mockOverrides.current = { active: [override("override-1")] };

    try {
      await render(
        <ThemeProvider>
          <OnCallOverviewScreen />
        </ThemeProvider>,
      );

      expect(flatStyle("oncall-overview-scroll").backgroundColor).toBe(
        darkColors.backgroundPrimary,
      );
      expect(flatStyle("oncall-status-card").backgroundColor).toBe(
        darkColors.backgroundElevated,
      );
      expect(flatStyle("quick-action-cover").backgroundColor).toBe(
        darkColors.backgroundElevated,
      );
      expect(firstChildStyle("pages-group").backgroundColor).toBe(
        darkColors.backgroundElevated,
      );
      expect(flatStyle("active-override-banner").backgroundColor).toBe(
        darkColors.statusInfoBg,
      );
      expect(flatStyle("shift-card-schedule-1-active").backgroundColor).toBe(
        darkColors.backgroundElevated,
      );
      for (const colour of collectColours(screen.toJSON() as JsonNode)) {
        expect(colour).not.toMatch(/^#[0-9a-f]{8}$/i);
        if (colour !== "transparent") {
          expect(Object.values(lightColors)).not.toContain(colour);
        }
      }
    } finally {
      mockColorScheme = "light";
    }
  });

  test("switches shift window between 14d, 30d and 60d and opens policies from Standing assignments", async (): Promise<void> => {
    mockMyShiftsDaysAhead.length = 0;
    mockNavigate.calls = [];
    mockDuty.current = {
      ...mockDuty.current,
      summary: {
        ...emptySummary(),
        standingAssignmentCount: 2,
      },
    };

    await render(<OnCallOverviewScreen />);

    expect(screen.getByTestId("shift-window-selector")).toBeTruthy();
    expect(mockMyShiftsDaysAhead[mockMyShiftsDaysAhead.length - 1]).toBe(14);

    await fireEvent.press(screen.getByText("Next 30d"));
    expect(mockMyShiftsDaysAhead[mockMyShiftsDaysAhead.length - 1]).toBe(30);

    await fireEvent.press(screen.getByText("Next 60d"));
    expect(mockMyShiftsDaysAhead[mockMyShiftsDaysAhead.length - 1]).toBe(60);

    await fireEvent.press(screen.getByTestId("standing-assignments-card"));
    expect(mockNavigate.calls).toContainEqual(["OnCallList", undefined]);
  });
});

function flatStyle(testID: string): Record<string, unknown> {
  return (StyleSheet.flatten(screen.getByTestId(testID).props.style) ??
    {}) as Record<string, unknown>;
}

function firstChildStyle(testID: string): Record<string, unknown> {
  const first: HostElement | string | undefined =
    screen.getByTestId(testID).children[0];

  if (!first || typeof first === "string") {
    throw new Error(`${testID} has no child surface`);
  }

  return (StyleSheet.flatten(first.props.style) ?? {}) as Record<
    string,
    unknown
  >;
}

type HostElement = ReturnType<typeof screen.getByTestId>;

interface JsonElementLike {
  props: { style?: StyleProp<ViewStyle> };
  children: Array<JsonElementLike | string> | null;
}

type JsonNode = JsonElementLike | JsonElementLike[] | string | null;

function collectColours(node: JsonNode): string[] {
  if (!node || typeof node === "string") {
    return [];
  }

  if (Array.isArray(node)) {
    return node.flatMap((child: JsonNode) => {
      return collectColours(child);
    });
  }

  const style: Record<string, unknown> = (StyleSheet.flatten(
    node.props.style,
  ) ?? {}) as Record<string, unknown>;

  return [
    ...Object.entries(style)
      .filter(([key, value]: [string, unknown]) => {
        return key.toLowerCase().includes("color") && typeof value === "string";
      })
      .map(([, value]: [string, unknown]) => {
        return value as string;
      }),
    ...(node.children ?? []).flatMap((child: JsonElementLike | string) => {
      return collectColours(child);
    }),
  ];
}
