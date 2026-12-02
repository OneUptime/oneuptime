import React from "react";
import { StyleSheet, type ViewStyle, type TextStyle } from "react-native";
import {
  act,
  render,
  screen,
  waitFor,
  fireEvent,
  within,
} from "@testing-library/react-native";
import {
  afterEach,
  describe,
  expect,
  jest,
  test,
  beforeEach,
} from "@jest/globals";
import { SafeAreaInsetsContext } from "react-native-safe-area-context";
import { HeaderHeightContext } from "@react-navigation/elements";
import HomeScreen from "./HomeScreen";
import { AppProduct } from "../api/serverProducts";
import * as ServerProductsApi from "../api/serverProducts";
import {
  loadProductsOffOnServer,
  resetProductsOffOnServer,
} from "../hooks/useProductsOffOnServer";
import { WindowLayoutProvider } from "../layout/WindowLayoutProvider";
import { TABLETOP_FOLD_GAP } from "../layout/windowLayout";
import { getScreenBottomPadding } from "../theme/layout";
import {
  createTestPostureSource,
  bookReport,
  flatReport,
  tabletopReport,
  type TestPostureSource,
} from "../__tests__/postureTestSource";
import type { FoldReport } from "../layout/windowPosture";
import {
  TEST_WINDOWS,
  resetWindowSize,
  resizeWindow,
  setWindowSize,
} from "../__tests__/windowSize";
import { useAllProjectCounts } from "../hooks/useAllProjectCounts";
import { useOnCallDuty } from "../hooks/useOnCallDuty";
import type { SecurityCaseCounts } from "../hooks/useSecurityCases";
import type { UseScheduledMaintenanceSummaryResult } from "../hooks/useScheduledMaintenance";
import type {
  HomeUrgentItem,
  UseHomeUrgentItemsResult,
} from "../hooks/useHomeUrgentItems";
import { makeProject } from "../__tests__/testSupport";
import { ThemeProvider } from "../theme";
import { darkColors, lightColors } from "../theme/colors";
import { radius, spacing } from "../theme/tokens";
import type { ProjectItem } from "../api/types";
import type { OnCallDutySummary } from "../oncall/duty";

/*
 * Home is a verdict screen. A responder glances at it, reads the digits, and
 * decides whether anything needs them. That makes a "0" the most consequential
 * thing this file renders, and there are three completely different states
 * that used to arrive at the same 0:
 *
 *   - the request is still in flight,
 *   - the request failed,
 *   - the request came back and there is genuinely nothing outstanding.
 *
 * Only the third one has earned the number. Every count out of
 * useAllProjectCounts falls back to 0 when its query has no data, so without
 * consulting isLoading AND isError the screen tells a responder "nothing is
 * down" on the strength of a request that never landed - which on an on-call
 * app is not a cosmetic bug.
 *
 * The same applies, harder, to the on-call card. "You're not on call" is a
 * sentence that makes people put the phone down, and useOnCallDuty reports the
 * same `isOnCall: false` whether every project answered and none of them put
 * this responder on duty or nothing answered at all.
 *
 * The hooks themselves are covered by their own suites. Here they are stand-ins
 * whose state each test sets directly, because the question under test is
 * purely which claim this screen is willing to make from a given hook state.
 * The `mock` prefix is what lets jest.mock's hoisted factories reach them.
 */

type CountsState = ReturnType<typeof useAllProjectCounts>;
type OnCallState = ReturnType<typeof useOnCallDuty>;

/* Pinned so the countdowns below are arithmetic rather than a race. */
const mockNowMs: number = new Date(2026, 2, 3, 12, 0, 0, 0).getTime();

const mockCounts: { current: CountsState } = {
  current: {} as CountsState,
};

const mockOnCall: { current: OnCallState } = {
  current: {} as OnCallState,
};

/*
 * Security cases, which most people on call never see: unless a test says
 * otherwise, the person cannot see any (the hook's own suite owns how it
 * decides), so Home is the Home it always was.
 */
const mockSecurityRefetch: jest.Mock = jest.fn(async () => {
  return undefined;
});

function securityCountsWith(
  overrides: Partial<SecurityCaseCounts> = {},
): SecurityCaseCounts {
  return {
    isAvailable: false,
    openCount: undefined,
    awaitingApprovalCount: undefined,
    isLoading: false,
    isError: false,
    refetch: mockSecurityRefetch as unknown as () => Promise<void>,
    ...overrides,
  };
}

const mockSecurityCounts: { current: SecurityCaseCounts } = {
  current: securityCountsWith(),
};

const mockMaintenanceRefetch: jest.Mock = jest.fn(async () => {
  return undefined;
});

function maintenanceSummaryWith(
  overrides: Partial<UseScheduledMaintenanceSummaryResult> = {},
): UseScheduledMaintenanceSummaryResult {
  return {
    ongoingCount: 0,
    upcomingCount: 0,
    totalActiveCount: 0,
    isAvailable: false,
    isLoading: false,
    isError: false,
    refetch: mockMaintenanceRefetch as unknown as () => Promise<void>,
    ...overrides,
  };
}

const mockMaintenanceSummary: {
  current: UseScheduledMaintenanceSummaryResult;
} = {
  current: maintenanceSummaryWith(),
};

const mockUrgentRefetch: jest.Mock = jest.fn(async () => {
  return undefined;
});

const mockUrgentItems: { current: HomeUrgentItem[] } = {
  current: [],
};

const mockProjects: { current: ProjectItem[] } = { current: [] };
const mockNavigate: jest.Mock = jest.fn();

const mockProjectLoadError: { current: Error | null } = { current: null };
const mockIsLoadingProjects: { current: boolean } = { current: false };
const mockRefreshProjects: jest.Mock = jest.fn(async () => {
  return undefined;
});
const mockLightImpact: jest.Mock = jest.fn();

/*
 * The device appearance. ThemeProvider reads it through useColorScheme, which
 * react-native exposes through a getter that cannot be spied on, so the
 * module behind it is replaced. Screens rendered without a provider fall back
 * to the light palette regardless.
 */
const mockColorScheme: { current: "light" | "dark" } = { current: "light" };

jest.mock("react-native/Libraries/Utilities/useColorScheme", () => {
  return {
    __esModule: true,
    default: (): "light" | "dark" => {
      return mockColorScheme.current;
    },
  };
});

jest.mock("../hooks/useAllProjectCounts", () => {
  return {
    useAllProjectCounts: () => {
      return mockCounts.current;
    },
  };
});

jest.mock("../hooks/useOnCallDuty", () => {
  return {
    useOnCallDuty: () => {
      return mockOnCall.current;
    },
  };
});

jest.mock("../hooks/useSecurityCases", () => {
  return {
    useSecurityCaseCounts: () => {
      return mockSecurityCounts.current;
    },
  };
});

jest.mock("../hooks/useScheduledMaintenance", () => {
  return {
    useScheduledMaintenanceSummary: () => {
      return mockMaintenanceSummary.current;
    },
  };
});

jest.mock("../hooks/useHomeUrgentItems", () => {
  return {
    useHomeUrgentItems: (): UseHomeUrgentItemsResult => {
      return {
        items: mockUrgentItems.current,
        isLoading: false,
        refetch: mockUrgentRefetch as unknown as () => Promise<void>,
      };
    },
  };
});

/*
 * The recent lists a search typed on Home reads. Home asks for them only
 * while a search is up, so the rest of this suite never reaches them.
 */
const mockSearchIncidents: { current: Array<Record<string, unknown>> } = {
  current: [],
};
const mockSearchAlerts: { current: Array<Record<string, unknown>> } = {
  current: [],
};
const mockSearchMonitors: { current: Array<Record<string, unknown>> } = {
  current: [],
};

function mockSearchList(items: Array<Record<string, unknown>>): {
  items: Array<Record<string, unknown>>;
  isLoading: boolean;
  isError: boolean;
  refetch: () => Promise<void>;
} {
  return {
    items,
    isLoading: false,
    isError: false,
    refetch: async () => {
      return undefined;
    },
  };
}

jest.mock("../hooks/useAllProjectIncidents", () => {
  return {
    DEFAULT_LIST_FETCH_LIMIT: 100,
    useAllProjectIncidents: () => {
      return mockSearchList(mockSearchIncidents.current);
    },
  };
});

jest.mock("../hooks/useAllProjectAlerts", () => {
  return {
    useAllProjectAlerts: () => {
      return mockSearchList(mockSearchAlerts.current);
    },
  };
});

jest.mock("../hooks/useAllProjectMonitors", () => {
  return {
    useAllProjectMonitors: () => {
      return mockSearchList(mockSearchMonitors.current);
    },
  };
});

jest.mock("../hooks/useNow", () => {
  return {
    useNow: () => {
      return mockNowMs;
    },
  };
});

jest.mock("../hooks/useProject", () => {
  return {
    useActiveProject: () => {
      return {
        projectList: mockProjects.current,
        isLoadingProjects: mockIsLoadingProjects.current,
        projectLoadError: mockProjectLoadError.current,
        refreshProjects: mockRefreshProjects,
      };
    },
  };
});

jest.mock("../hooks/useHaptics", () => {
  return {
    useHaptics: () => {
      return {
        successFeedback: jest.fn(),
        errorFeedback: jest.fn(),
        lightImpact: mockLightImpact,
        mediumImpact: jest.fn(),
        selectionFeedback: jest.fn(),
      };
    },
  };
});

jest.mock("@react-navigation/native", () => {
  return {
    useNavigation: () => {
      return { navigate: mockNavigate };
    },
    useFocusEffect: () => {
      return undefined;
    },
  };
});

/*
 * The SSO banner is not what these tests are about, and it is driven by
 * storage rather than by a hook. A responder with nothing pending keeps it off
 * the screen entirely.
 */
jest.mock("../storage/ssoTokens", () => {
  return {
    getSsoTokens: async () => {
      return {};
    },
    getGlobalSsoToken: async () => {
      return null;
    },
  };
});

jest.mock("../sso/ssoDenials", () => {
  return {
    isProjectSsoDenied: () => {
      return false;
    },
  };
});

function countsWith(overrides: Partial<CountsState> = {}): CountsState {
  return {
    incidentCount: 0,
    alertCount: 0,
    incidentEpisodeCount: 0,
    alertEpisodeCount: 0,
    monitorCount: 0,
    disabledMonitorCount: 0,
    inoperationalMonitorCount: 0,
    isLoading: false,
    isError: false,
    refetch: jest.fn(async () => {
      return undefined;
    }) as unknown as () => Promise<void>,
    ...overrides,
  };
}

function dutySummary(
  overrides: Partial<OnCallDutySummary> = {},
): OnCallDutySummary {
  return {
    isOnCall: false,
    activeShifts: [],
    upcomingShifts: [],
    nextHandoffAt: null,
    nextShiftStartsAt: null,
    standingAssignmentCount: 0,
    scheduleAssignmentCount: 0,
    ...overrides,
  };
}

function onCallWith(overrides: Partial<OnCallState> = {}): OnCallState {
  return {
    summary: dutySummary(),
    assignmentsByProject: [],
    schedules: [],
    isLoading: false,
    isError: false,
    refetch: jest.fn(async () => {
      return undefined;
    }) as unknown as () => Promise<void>,
    ...overrides,
  };
}

/*
 * A settled, unambiguous on-call state for the tests that are about the count
 * cards: on duty, and by a standing assignment rather than a shift, so the
 * card draws neither a placeholder nor a countdown of its own. Any "--" or "0"
 * those tests find on the screen can then only have come from a stat card.
 */
function onCallOnDuty(): OnCallState {
  return onCallWith({
    summary: dutySummary({ isOnCall: true, standingAssignmentCount: 2 }),
  });
}

describe("Home shortcuts open the view their labels promise", () => {
  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockCounts.current = countsWith();
    mockOnCall.current = onCallOnDuty();
  });

  test.each([
    [
      "Active Incidents",
      "Inbox",
      "InboxList",
      {
        initialView: "incidents",
        initialSegment: "incidents",
        initialFilter: "active",
      },
    ],
    [
      "Active Alerts",
      "Inbox",
      "InboxList",
      {
        initialView: "alerts",
        initialSegment: "alerts",
        initialFilter: "active",
      },
    ],
    [
      "Incident Episodes",
      "Inbox",
      "InboxList",
      {
        initialView: "incidents",
        initialSegment: "episodes",
        initialFilter: "active",
      },
    ],
    [
      "Alert Episodes",
      "Inbox",
      "InboxList",
      {
        initialView: "alerts",
        initialSegment: "episodes",
        initialFilter: "active",
      },
    ],
    ["Monitor issues", "Monitors", "MonitorsList", { initialFilter: "issues" }],
    [
      "Disabled monitors",
      "Monitors",
      "MonitorsList",
      { initialFilter: "disabled" },
    ],
    ["All monitors", "Monitors", "MonitorsList", { initialFilter: "all" }],
  ])(
    "%s opens its matching segment and filter",
    async (
      label: string,
      tab: string,
      destination: string,
      params: Record<string, string>,
    ) => {
      await render(<HomeScreen />);
      await fireEvent.press(
        screen.getByRole("button", { name: `0 ${label}. Tap to view.` }),
      );
      expect(mockNavigate).toHaveBeenCalledWith(tab, {
        screen: destination,
        params,
      });
    },
  );

  test("the final card has a full tab bar and breathing room below it", async () => {
    await render(<HomeScreen />);
    expect(
      screen.getByTestId("home-scroll").props.contentContainerStyle
        .paddingBottom,
    ).toBeGreaterThanOrEqual(124);
  });

  test("SSO recovery preserves Settings as the back destination", async () => {
    mockProjects.current = [makeProject({ requireSsoForLogin: true })];
    await render(<HomeScreen />);
    const recovery: ReturnType<typeof screen.getByRole> =
      await screen.findByRole("button", {
        name: "Some projects require SSO authentication. Tap to authenticate.",
      });
    await fireEvent.press(recovery);
    expect(mockNavigate).toHaveBeenCalledWith("Settings", {
      screen: "ProjectsList",
      initial: false,
    });
  });
});

describe("A stat card never claims a count it does not have", () => {
  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockCounts.current = countsWith();
    mockOnCall.current = onCallOnDuty();
  });

  test("the monitor cards show a placeholder while their counts are in flight", async () => {
    mockCounts.current = countsWith({ isLoading: true });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(
        screen.getByLabelText(
          "Monitor issues, not available yet. Tap to view.",
        ),
      ).toBeTruthy();
    });

    expect(
      screen.getByLabelText(
        "Disabled monitors, not available yet. Tap to view.",
      ),
    ).toBeTruthy();

    /*
     * Nowhere on the screen, not just not on those two cards: an unfetched
     * count has no business appearing as a number anywhere.
     */
    expect(screen.queryByText("0")).toBeNull();
  });

  test("a zero the account actually reported is printed as a zero", async () => {
    mockCounts.current = countsWith();

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(
        screen.getByLabelText("0 Monitor issues. Tap to view."),
      ).toBeTruthy();
    });

    expect(
      screen.getByLabelText("0 Disabled monitors. Tap to view."),
    ).toBeTruthy();
    expect(screen.queryByText("--")).toBeNull();
  });

  test("a count whose request failed is not printed as a zero", async () => {
    mockCounts.current = countsWith({ isError: true });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(
        screen.getByLabelText(
          "Monitor issues, not available yet. Tap to view.",
        ),
      ).toBeTruthy();
    });

    expect(
      screen.getByLabelText(
        "Disabled monitors, not available yet. Tap to view.",
      ),
    ).toBeTruthy();
    expect(screen.queryByText("0")).toBeNull();
  });

  test("a failure retires the counts that did come back too", async () => {
    /*
     * useAllProjectCounts reports one isError across seven requests and cannot
     * say which of them failed, so a screen that kept printing the numbers it
     * happens to hold would be presenting a mixture of fact and fallback with
     * no way for the responder to tell them apart.
     */
    mockCounts.current = countsWith({ incidentCount: 4, isError: true });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(
        screen.getByLabelText(
          "Active Incidents, not available yet. Tap to view.",
        ),
      ).toBeTruthy();
    });

    expect(screen.queryByText("4")).toBeNull();
  });

  test("all seven individual counts are withheld while loading", async () => {
    /*
     * The headline number is a sum of four counts that are all still 0 by
     * fallback, which made it the most confident "nothing is happening" on the
     * screen. Seven cards plus the total is every number the counts feed.
     */
    mockCounts.current = countsWith({ isLoading: true });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(screen.getAllByText("--")).toHaveLength(7);
    });
  });

  test("real counts are still rendered once they land", async () => {
    mockCounts.current = countsWith({
      incidentCount: 1,
      alertCount: 2,
      incidentEpisodeCount: 3,
      alertEpisodeCount: 4,
      monitorCount: 12,
      disabledMonitorCount: 5,
      inoperationalMonitorCount: 6,
    });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(screen.getByText("12")).toBeTruthy();
    });

    expect(
      screen.getByLabelText("5 Disabled monitors. Tap to view."),
    ).toBeTruthy();
    expect(
      screen.getByLabelText("6 Monitor issues. Tap to view."),
    ).toBeTruthy();

    // Related episodes are not added to their incidents as a misleading total.
    expect(screen.queryByText("Total active items")).toBeNull();
    expect(screen.getByText("Incident Episodes")).toBeTruthy();
    expect(screen.queryByText("--")).toBeNull();
  });
});

describe("The on-call card distinguishes not on call from could not ask", () => {
  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockCounts.current = countsWith();
    mockOnCall.current = onCallWith();
  });

  test("a settled answer of no duty is reported as not on call", async () => {
    mockOnCall.current = onCallWith();

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(screen.getByText("You're not on call")).toBeTruthy();
    });

    expect(screen.getByText("Off call")).toBeTruthy();
    expect(screen.getByText("No active on-call assignments")).toBeTruthy();
    expect(screen.queryByText("--")).toBeNull();
  });

  test("a duty check that failed is not an all-clear", async () => {
    /*
     * The reason this file exists. `isOnCall` is false here because nothing
     * answered, not because the answer was no, and a responder who reads OFF
     * CALL off this card stops watching their phone.
     */
    mockOnCall.current = onCallWith({ isError: true });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(
        screen.getByText("Could not load your on-call status"),
      ).toBeTruthy();
    });

    expect(screen.getByText("Pull to refresh or try again.")).toBeTruthy();
    expect(screen.queryByText("You're not on call")).toBeNull();
    expect(screen.queryByText("Off call")).toBeNull();

    /*
     * The counts are settled zeros in this test, so the only placeholder that
     * can be on the screen is the on-call badge.
     */
    expect(screen.getAllByText("--")).toHaveLength(1);
  });

  test("a duty check that failed does not tell a screen reader they are off duty either", async () => {
    /*
     * The card's spoken label is a second copy of the same claim, and it is
     * the only copy a responder using VoiceOver gets.
     */
    mockOnCall.current = onCallWith({ isError: true });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(
        screen.getByLabelText(/Your on-call status could not be loaded/),
      ).toBeTruthy();
    });

    expect(screen.queryByLabelText(/You are not on call/)).toBeNull();
  });

  test("a duty check still in flight has not answered yet", async () => {
    mockOnCall.current = onCallWith({ isLoading: true });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(screen.getByText("Checking your duty status...")).toBeTruthy();
    });

    expect(screen.queryByText("You're not on call")).toBeNull();
    expect(screen.queryByText("Off call")).toBeNull();
    expect(screen.getAllByText("--")).toHaveLength(1);
  });

  test("an active shift is counted down to its handoff", async () => {
    mockOnCall.current = onCallWith({
      summary: dutySummary({
        isOnCall: true,
        scheduleAssignmentCount: 1,
        nextHandoffAt: new Date(2026, 2, 3, 14, 0, 0, 0).toISOString(),
      }),
    });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(screen.getByText("You're on call")).toBeTruthy();
    });

    expect(screen.getByText("On call")).toBeTruthy();
    expect(screen.getByText("Handoff in 2h")).toBeTruthy();
  });

  test("a standing assignment is not given a handoff it does not have", async () => {
    /*
     * An escalation rule that names somebody directly has no window at all, so
     * there is no boundary to count down to. Borrowing one from an unrelated
     * schedule would be the app telling a responder when they can stop.
     */
    mockOnCall.current = onCallWith({
      summary: dutySummary({ isOnCall: true, standingAssignmentCount: 1 }),
    });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(
        screen.getByText("1 active assignment · no scheduled handoff"),
      ).toBeTruthy();
    });

    expect(screen.getByText("On call")).toBeTruthy();
    expect(screen.queryByText(/Handoff in/)).toBeNull();
  });

  test("an off-duty responder is told when they are next on", async () => {
    mockOnCall.current = onCallWith({
      summary: dutySummary({
        nextShiftStartsAt: new Date(2026, 2, 4, 9, 0, 0, 0).toISOString(),
      }),
    });

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(screen.getByText("Next shift starts in 21h")).toBeTruthy();
    });

    expect(screen.getByText("Off call")).toBeTruthy();
  });
});

describe("An empty project list says which kind of empty it is", () => {
  beforeEach(() => {
    mockProjects.current = [];
    mockProjectLoadError.current = null;
    mockCounts.current = countsWith();
    mockOnCall.current = onCallWith();
  });

  test("an account that really holds no projects gets the onboarding copy", async () => {
    await render(<HomeScreen />);

    await waitFor(() => {
      expect(screen.getByText("No Projects Found")).toBeTruthy();
    });

    expect(screen.getByText(/Contact your administrator/i)).toBeTruthy();
  });

  test("a project list that could not be fetched is not reported as no access", async () => {
    /*
     * The same empty array reaches this screen either way, and the old copy
     * sent a responder whose request had simply failed off to their
     * administrator for access they already have - while every incident they
     * are responsible for stayed invisible.
     */
    mockProjectLoadError.current = new Error("Network request failed");

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(screen.getByText("Could Not Load Projects")).toBeTruthy();
    });

    expect(screen.queryByText("No Projects Found")).toBeNull();
    expect(screen.queryByText(/Contact your administrator/i)).toBeNull();
    expect(screen.getByText(/not the same as you having none/i)).toBeTruthy();
  });

  test("Retry asks for the project list again", async () => {
    mockProjectLoadError.current = new Error("Network request failed");

    await render(<HomeScreen />);
    await fireEvent.press(screen.getByRole("button", { name: "Retry" }));

    expect(mockRefreshProjects).toHaveBeenCalledTimes(1);
  });
});

type RenderedElement = ReturnType<typeof screen.getByText>;

function flatStyle(element: RenderedElement): ViewStyle & TextStyle {
  return (StyleSheet.flatten(element.props["style"]) ?? {}) as ViewStyle &
    TextStyle;
}

/*
 * The surface a ListGroup draws its rows on. The group's own testID sits on
 * an unstyled column that also holds the optional title and footer; the
 * rounded card is its first rendered child when there is no title.
 */
function groupSurface(testID: string): RenderedElement {
  const group: RenderedElement = screen.getByTestId(testID);
  const surface: unknown = group.children[0];
  if (!surface || typeof surface === "string") {
    throw new Error(`${testID} rendered no surface`);
  }
  return surface as RenderedElement;
}

async function renderInTheme(scheme: "light" | "dark"): Promise<void> {
  mockColorScheme.current = scheme;
  await render(
    <ThemeProvider>
      <HomeScreen />
    </ThemeProvider>,
  );
}

describe("The Needs attention tiles", () => {
  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockCounts.current = countsWith();
    mockOnCall.current = onCallOnDuty();
    mockColorScheme.current = "light";
  });

  test("each tile leads with its count and says whether it needs a response", async () => {
    mockCounts.current = countsWith({ incidentCount: 3, alertCount: 0 });

    await render(<HomeScreen />);

    const incidents: RenderedElement = screen.getByTestId(
      "home-tile-incidents",
    );
    const alerts: RenderedElement = screen.getByTestId("home-tile-alerts");

    expect(within(incidents).getByText("3")).toBeTruthy();
    expect(within(incidents).getByText("Active Incidents")).toBeTruthy();
    expect(within(incidents).getByText("Needs response")).toBeTruthy();
    expect(within(alerts).getByText("0")).toBeTruthy();
    expect(within(alerts).getByText("All clear")).toBeTruthy();
  });

  test("a count that needs a response is drawn in its accent, a zero stays neutral", async () => {
    mockCounts.current = countsWith({ incidentCount: 2, alertCount: 0 });

    await render(<HomeScreen />);

    expect(
      flatStyle(screen.getByTestId("home-tile-incidents-count")).color,
    ).toBe(lightColors.severityCritical);
    expect(flatStyle(screen.getByTestId("home-tile-alerts-count")).color).toBe(
      lightColors.textPrimary,
    );
    expect(
      flatStyle(screen.getByTestId("home-tile-incidents-status-dot"))
        .backgroundColor,
    ).toBe(lightColors.severityCritical);
    expect(
      flatStyle(screen.getByTestId("home-tile-alerts-status-dot"))
        .backgroundColor,
    ).toBe(lightColors.statusSuccess);
  });

  test("while counts load, tiles say they are checking rather than all clear", async () => {
    mockCounts.current = countsWith({ isLoading: true });

    await render(<HomeScreen />);

    expect(screen.getAllByText("Checking…")).toHaveLength(2);
    expect(screen.queryByText("All clear")).toBeNull();
    expect(
      within(screen.getByTestId("home-tile-incidents")).getByText("--"),
    ).toBeTruthy();
    expect(
      within(screen.getByTestId("home-tile-alerts")).getByText("--"),
    ).toBeTruthy();
  });

  test("a failed count read is explained, and Retry counts asks again", async () => {
    const refetch: jest.Mock = jest.fn(async () => {
      return undefined;
    });
    mockCounts.current = countsWith({
      isError: true,
      refetch: refetch as unknown as () => Promise<void>,
    });

    await render(<HomeScreen />);

    expect(
      screen.getByText(
        "Counts are unavailable. Open a list or retry to check the latest status.",
      ),
    ).toBeTruthy();
    expect(screen.getByRole("alert")).toBeTruthy();
    expect(screen.getAllByText("Unavailable")).toHaveLength(2);
    expect(screen.queryByText("All clear")).toBeNull();

    await fireEvent.press(screen.getByRole("button", { name: "Retry counts" }));

    expect(refetch).toHaveBeenCalledTimes(1);
  });

  test("settled counts show no failure notice", async () => {
    await render(<HomeScreen />);

    expect(screen.queryByRole("button", { name: "Retry counts" })).toBeNull();
    expect(screen.queryByText(/Counts are unavailable/)).toBeNull();
  });

  test("a tile press is felt before it navigates", async () => {
    await render(<HomeScreen />);

    await fireEvent.press(screen.getByTestId("home-tile-alerts"));

    expect(mockLightImpact).toHaveBeenCalledTimes(1);
    expect(mockNavigate).toHaveBeenCalledWith("Inbox", {
      screen: "InboxList",
      params: {
        initialView: "alerts",
        initialSegment: "alerts",
        initialFilter: "active",
      },
    });
  });

  test("tiles and their counts keep their card surface and tabular digits", async () => {
    mockCounts.current = countsWith({ incidentCount: 7 });

    await render(<HomeScreen />);

    const tile: RenderedElement = screen.getByRole("button", {
      name: "7 Active Incidents. Tap to view.",
    });
    expect(tile).toHaveStyle({
      backgroundColor: lightColors.backgroundElevated,
      borderRadius: radius.lg,
      padding: spacing.lg,
    });
    expect(
      flatStyle(screen.getByTestId("home-tile-incidents-count")).fontVariant,
    ).toEqual(["tabular-nums"]);
    expect(
      flatStyle(screen.getByTestId("home-row-all-monitors-count")).fontVariant,
    ).toEqual(["tabular-nums"]);
  });
});

describe("The on-call card", () => {
  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockCounts.current = countsWith();
    mockOnCall.current = onCallWith();
    mockColorScheme.current = "light";
  });

  test("opens the On-Call tab", async () => {
    await render(<HomeScreen />);

    await fireEvent.press(screen.getByTestId("home-oncall-card"));

    expect(mockLightImpact).toHaveBeenCalledTimes(1);
    expect(mockNavigate).toHaveBeenCalledWith("OnCall");
  });

  test("on duty is a success pill with a dot", async () => {
    mockOnCall.current = onCallOnDuty();

    await render(<HomeScreen />);

    expect(screen.getByTestId("home-oncall-status")).toHaveStyle({
      backgroundColor: lightColors.statusSuccessBg,
    });
    expect(screen.getByTestId("home-oncall-status-dot")).toHaveStyle({
      backgroundColor: lightColors.oncallActive,
    });
  });

  test("off duty is a neutral pill without a dot", async () => {
    await render(<HomeScreen />);

    expect(screen.getByTestId("home-oncall-status")).toHaveStyle({
      backgroundColor: lightColors.backgroundTertiary,
    });
    expect(screen.queryByTestId("home-oncall-status-dot")).toBeNull();
  });

  test("a failed duty check is a warning, never a success", async () => {
    mockOnCall.current = onCallWith({ isError: true });

    await render(<HomeScreen />);

    expect(screen.getByTestId("home-oncall-status")).toHaveStyle({
      backgroundColor: lightColors.statusWarningBg,
    });
    expect(screen.queryByTestId("home-oncall-status-dot")).toBeNull();
  });

  test("the card is a rounded surface, not a bare strip", async () => {
    await render(<HomeScreen />);

    expect(screen.getByTestId("home-oncall-card")).toHaveStyle({
      backgroundColor: lightColors.backgroundElevated,
      borderRadius: radius.lg,
    });
  });
});

/*
 * A product the server's admin switched off has nothing on Home (#7478):
 * no tile, row or card of it, as it has no tab.
 */
describe("Home leaves out the products the server switched off", () => {
  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockOnCall.current = onCallOnDuty();
    mockColorScheme.current = "light";
    mockCounts.current = countsWith({ incidentCount: 2, alertCount: 1 });
  });

  afterEach(() => {
    resetProductsOffOnServer();
    jest.restoreAllMocks();
  });

  async function switchOff(products: Array<AppProduct>): Promise<void> {
    jest
      .spyOn(ServerProductsApi, "fetchProductsOffOnServer")
      .mockResolvedValue(new Set(products));
    await loadProductsOffOnServer("project-1");
  }

  test("Incidents and On-Call off: no incident tile or episodes, no on-call card", async () => {
    await switchOff([AppProduct.Incidents, AppProduct.OnCall]);

    await render(<HomeScreen />);

    expect(screen.queryByTestId("home-tile-incidents")).toBeNull();
    expect(screen.queryByTestId("home-row-incident-episodes")).toBeNull();
    expect(screen.queryByTestId("home-oncall-card")).toBeNull();
    expect(screen.getByTestId("home-tile-alerts")).toBeTruthy();
    expect(screen.getByTestId("home-row-alert-episodes")).toBeTruthy();
  });

  test("Monitors off: no service health", async () => {
    await switchOff([AppProduct.Monitors]);

    await render(<HomeScreen />);

    expect(screen.queryByTestId("home-service-health")).toBeNull();
    expect(screen.getByTestId("home-tile-incidents")).toBeTruthy();
  });

  test("Incidents and Alerts off: no Needs attention and no grouped events", async () => {
    await switchOff([AppProduct.Incidents, AppProduct.Alerts]);

    await render(<HomeScreen />);

    expect(screen.queryByText("Needs attention")).toBeNull();
    expect(screen.queryByTestId("home-grouped-events")).toBeNull();
    expect(screen.getByTestId("home-oncall-card")).toBeTruthy();
  });

  test("nothing off: everything as before", async () => {
    await render(<HomeScreen />);

    expect(screen.getByTestId("home-tile-incidents")).toBeTruthy();
    expect(screen.getByTestId("home-oncall-card")).toBeTruthy();
    expect(screen.getByTestId("home-service-health")).toBeTruthy();
    expect(screen.getByTestId("home-grouped-events")).toBeTruthy();
  });
});

describe("Service health and grouped event rows", () => {
  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockOnCall.current = onCallOnDuty();
    mockColorScheme.current = "light";
    mockCounts.current = countsWith({
      monitorCount: 9,
      inoperationalMonitorCount: 2,
      disabledMonitorCount: 1,
      incidentEpisodeCount: 4,
      alertEpisodeCount: 5,
    });
  });

  test.each([
    ["home-row-monitor-issues", "Monitor issues", "2"],
    ["home-row-all-monitors", "All monitors", "9"],
    ["home-row-disabled-monitors", "Disabled monitors", "1"],
    ["home-row-incident-episodes", "Incident Episodes", "4"],
    ["home-row-alert-episodes", "Alert Episodes", "5"],
  ])(
    "%s shows its label beside its count",
    async (testID: string, label: string, count: string) => {
      await render(<HomeScreen />);

      const row: RenderedElement = screen.getByTestId(testID);
      expect(within(row).getByText(label)).toBeTruthy();
      expect(within(row).getByText(count)).toBeTruthy();
    },
  );

  test("monitor issues are highlighted only when there are some", async () => {
    const view: Awaited<ReturnType<typeof render>> = await render(
      <HomeScreen />,
    );

    /*
     * A row's count sits in the quiet grey the system's lists give a value,
     * so the one that deserves a second look is the only one in colour.
     */
    expect(
      flatStyle(screen.getByTestId("home-row-monitor-issues-count")),
    ).toMatchObject({ color: lightColors.statusError, fontWeight: "600" });
    expect(
      flatStyle(screen.getByTestId("home-row-all-monitors-count")).color,
    ).toBe(lightColors.textSecondary);

    mockCounts.current = countsWith({ inoperationalMonitorCount: 0 });
    await view.rerender(<HomeScreen />);

    expect(
      flatStyle(screen.getByTestId("home-row-monitor-issues-count")).color,
    ).toBe(lightColors.textSecondary);
  });

  test("a row's icon is grey, unless its count is one that needs a look", async () => {
    const view: Awaited<ReturnType<typeof render>> = await render(
      <HomeScreen />,
    );

    /*
     * A list of icons in five colours read as five warnings. Only a row
     * whose count deserves a second look colours its icon, with its count.
     */
    function iconTint(testID: string): string | undefined {
      const glyph: RenderedElement = within(
        screen.getByTestId(`${testID}-icon`),
      ).getByText(/./);
      return flatStyle(glyph).color as string | undefined;
    }

    expect(iconTint("home-row-monitor-issues")).toBe(lightColors.statusError);
    for (const testID of [
      "home-row-all-monitors",
      "home-row-disabled-monitors",
      "home-row-incident-episodes",
      "home-row-alert-episodes",
    ]) {
      expect(iconTint(testID)).toBe(lightColors.textSecondary);
    }

    mockCounts.current = countsWith({ inoperationalMonitorCount: 0 });
    await view.rerender(<HomeScreen />);

    expect(iconTint("home-row-monitor-issues")).toBe(lightColors.textSecondary);
  });

  test("unknown counts in rows are muted placeholders", async () => {
    mockCounts.current = countsWith({ isLoading: true });

    await render(<HomeScreen />);

    const count: RenderedElement = screen.getByTestId(
      "home-row-monitor-issues-count",
    );
    expect(count.props.children).toBe("--");
    expect(flatStyle(count).color).toBe(lightColors.textTertiary);
  });

  test("rows sit on rounded grouped surfaces", async () => {
    await render(<HomeScreen />);

    for (const group of ["home-service-health", "home-grouped-events"]) {
      expect(groupSurface(group)).toHaveStyle({
        backgroundColor: lightColors.backgroundElevated,
        borderRadius: radius.lg,
      });
    }
    expect(
      screen.getByText("Episodes bring related incidents or alerts together."),
    ).toBeTruthy();
  });

  test("a row press is felt before it navigates", async () => {
    await render(<HomeScreen />);

    await fireEvent.press(screen.getByTestId("home-row-alert-episodes"));

    expect(mockLightImpact).toHaveBeenCalledTimes(1);
    expect(mockNavigate).toHaveBeenCalledWith("Inbox", {
      screen: "InboxList",
      params: {
        initialView: "alerts",
        initialSegment: "episodes",
        initialFilter: "active",
      },
    });
  });
});

describe("The SSO banner", () => {
  beforeEach(() => {
    mockProjectLoadError.current = null;
    mockCounts.current = countsWith();
    mockOnCall.current = onCallOnDuty();
    mockColorScheme.current = "light";
  });

  test("names every project that still needs single sign-on", async () => {
    mockProjects.current = [
      makeProject({ _id: "p1", name: "Payments", requireSsoForLogin: true }),
      makeProject({ _id: "p2", name: "Search", requireSsoForLogin: true }),
      makeProject({ _id: "p3", name: "Open", requireSsoForLogin: false }),
    ];

    await render(<HomeScreen />);

    const banner: RenderedElement =
      await screen.findByTestId("home-sso-banner");
    expect(
      within(banner).getByText("SSO Authentication Required"),
    ).toBeTruthy();
    expect(
      within(banner).getByText(
        "Sign in with SSO to see activity from Payments, Search.",
      ),
    ).toBeTruthy();
    expect(banner).toHaveStyle({
      backgroundColor: lightColors.statusWarningBg,
      borderRadius: radius.lg,
    });
  });

  test("is absent when no project needs it", async () => {
    mockProjects.current = [makeProject()];

    await render(<HomeScreen />);

    await waitFor(() => {
      expect(screen.getByText("Overview")).toBeTruthy();
    });
    expect(screen.queryByTestId("home-sso-banner")).toBeNull();
  });
});

describe("Home in light and dark appearance", () => {
  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockOnCall.current = onCallOnDuty();
    mockCounts.current = countsWith({ incidentCount: 1 });
  });

  test("a dark device paints the canvas, cards and text from the dark palette", async () => {
    await renderInTheme("dark");

    expect(screen.getByTestId("home-scroll")).toHaveStyle({
      backgroundColor: darkColors.backgroundPrimary,
    });
    for (const card of [
      "home-tile-incidents",
      "home-tile-alerts",
      "home-oncall-card",
    ]) {
      expect(screen.getByTestId(card)).toHaveStyle({
        backgroundColor: darkColors.backgroundElevated,
        borderRadius: radius.lg,
      });
    }
    for (const group of ["home-service-health", "home-grouped-events"]) {
      expect(groupSurface(group)).toHaveStyle({
        backgroundColor: darkColors.backgroundElevated,
        borderColor: darkColors.borderSubtle,
      });
    }
    expect(flatStyle(screen.getByText("Overview")).color).toBe(
      darkColors.textPrimary,
    );
    expect(flatStyle(screen.getByText("Active Alerts")).color).toBe(
      darkColors.textPrimary,
    );
    expect(
      flatStyle(screen.getByTestId("home-tile-incidents-count")).color,
    ).toBe(darkColors.severityCritical);
    expect(screen.getByTestId("home-oncall-status")).toHaveStyle({
      backgroundColor: darkColors.statusSuccessBg,
    });
  });

  test("an active tile stays an ordinary card: its colour is in the count and the dot", async () => {
    /*
     * A tinted wash, a coloured top bar and a coloured border made a busy
     * night look like an alarm panel. The tile keeps the card's hairline,
     * and the verdict is carried by the two things that say it.
     */
    await renderInTheme("dark");

    for (const tile of ["home-tile-incidents", "home-tile-alerts"]) {
      expect(screen.getByTestId(tile)).toHaveStyle({
        backgroundColor: darkColors.backgroundElevated,
        borderColor: darkColors.borderSubtle,
      });
    }
    expect(
      flatStyle(screen.getByTestId("home-tile-incidents-count")).color,
    ).toBe(darkColors.severityCritical);
    expect(
      flatStyle(screen.getByTestId("home-tile-incidents-status-dot"))
        .backgroundColor,
    ).toBe(darkColors.severityCritical);
  });

  test("a light device inside the same provider keeps the light palette", async () => {
    await renderInTheme("light");

    expect(screen.getByTestId("home-scroll")).toHaveStyle({
      backgroundColor: lightColors.backgroundPrimary,
    });
    expect(screen.getByTestId("home-tile-alerts")).toHaveStyle({
      backgroundColor: lightColors.backgroundElevated,
    });
    expect(flatStyle(screen.getByText("Active Alerts")).color).toBe(
      lightColors.textPrimary,
    );
  });

  test("the failure notice and the SSO banner follow dark mode too", async () => {
    mockCounts.current = countsWith({ isError: true });
    mockProjects.current = [makeProject({ requireSsoForLogin: true })];

    await renderInTheme("dark");

    expect(await screen.findByTestId("home-sso-banner")).toHaveStyle({
      backgroundColor: darkColors.statusWarningBg,
    });
    expect(
      flatStyle(
        screen.getByText(
          "Counts are unavailable. Open a list or retry to check the latest status.",
        ),
      ).color,
    ).toBe(darkColors.textPrimary);
  });

  test("screen gutters and section rhythm come from the spacing scale", async () => {
    await renderInTheme("dark");

    expect(
      screen.getByTestId("home-scroll").props.contentContainerStyle,
    ).toMatchObject({ padding: spacing.xl, gap: spacing.xxl });
  });
});

describe("Home on a wide window", () => {
  /*
   * An unfolded foldable on its side, a tablet: the response queue (needs
   * attention, on call) and service health (monitors, grouped events) stand
   * side by side instead of one long column stretched across the screen.
   * Held upright, a foldable gets one centred column. Either way the same
   * cards are on the page, in the same order for a screen reader.
   */
  afterEach(() => {
    resetWindowSize();
  });

  function columns(): Record<string, unknown> {
    return (StyleSheet.flatten(
      screen.getByTestId("home-columns").props.style,
    ) ?? {}) as Record<string, unknown>;
  }

  test("an unfolded foldable on its side puts the two halves of Home side by side", async () => {
    setWindowSize(TEST_WINDOWS.innerScreenOnItsSide);
    await render(<HomeScreen />);

    expect(columns()).toMatchObject({ flexDirection: "row" });
    expect(screen.getByTestId("home-column-response")).toHaveStyle({ flex: 1 });
    expect(screen.getByTestId("home-column-health")).toHaveStyle({ flex: 1 });
    expect(
      within(screen.getByTestId("home-column-response")).getByTestId(
        "home-oncall-card",
      ),
    ).toBeTruthy();
    expect(
      within(screen.getByTestId("home-column-health")).getByTestId(
        "home-service-health",
      ),
    ).toBeTruthy();
  });

  test("held upright, the same foldable gets one centred column of readable width", async () => {
    setWindowSize(TEST_WINDOWS.innerScreen);
    await render(<HomeScreen />);

    const gutter: number = (884 - 80 - 720) / 2;
    expect(columns()).toMatchObject({ flexDirection: "column" });
    expect(
      screen.getByTestId("home-scroll").props.contentContainerStyle,
    ).toMatchObject({ paddingLeft: gutter, paddingRight: gutter });
  });

  test("a phone keeps its one column and its 20-point gutters", async () => {
    setWindowSize(TEST_WINDOWS.coverScreen);
    await render(<HomeScreen />);

    expect(columns()).toMatchObject({ flexDirection: "column" });
    expect(
      screen.getByTestId("home-scroll").props.contentContainerStyle,
    ).toMatchObject({ paddingLeft: 20, paddingRight: 20 });
  });

  test("rotating the foldable moves the cards between layouts without losing them", async () => {
    setWindowSize(TEST_WINDOWS.innerScreen);
    await render(<HomeScreen />);
    await resizeWindow(TEST_WINDOWS.innerScreenOnItsSide);

    expect(columns()).toMatchObject({ flexDirection: "row" });
    expect(screen.getByTestId("home-tile-incidents")).toBeTruthy();
    expect(screen.getByTestId("home-grouped-events")).toBeTruthy();
  });
});

describe("Security cases on Home", () => {
  /*
   * Only for the people the Inbox shows Security to: those who can see the
   * project's cases, in a project that has had one. For everybody else Home
   * is the Home it always was. Its counts are their own requests, so their
   * failing - or being refused - never retires the counts above them.
   */
  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockOnCall.current = onCallOnDuty();
    mockColorScheme.current = "light";
    mockCounts.current = countsWith({ incidentCount: 2 });
    mockSecurityCounts.current = securityCountsWith();
  });

  test("somebody who cannot see cases gets no Security row", async () => {
    await render(<HomeScreen />);

    expect(screen.queryByTestId("home-security")).toBeNull();
    expect(screen.queryByText("Open security cases")).toBeNull();
  });

  test("somebody who can sees how many cases are open", async () => {
    mockSecurityCounts.current = securityCountsWith({
      isAvailable: true,
      openCount: 4,
      awaitingApprovalCount: 0,
    });

    await render(<HomeScreen />);

    const row: RenderedElement = screen.getByTestId("home-row-security-cases");
    expect(within(row).getByText("Open security cases")).toBeTruthy();
    expect(
      screen.getByTestId("home-row-security-cases-count").props.children,
    ).toBe("4");
    expect(screen.queryByText(/^Approval needed on/)).toBeNull();
    expect(
      flatStyle(screen.getByTestId("home-row-security-cases-count")).color,
    ).toBe(lightColors.statusWarning);
  });

  test("says how many cases wait for an approval, one or many", async () => {
    mockSecurityCounts.current = securityCountsWith({
      isAvailable: true,
      openCount: 4,
      awaitingApprovalCount: 1,
    });
    const view: Awaited<ReturnType<typeof render>> = await render(
      <HomeScreen />,
    );
    expect(screen.getByText("Approval needed on 1 case")).toBeTruthy();

    mockSecurityCounts.current = securityCountsWith({
      isAvailable: true,
      openCount: 4,
      awaitingApprovalCount: 3,
    });
    await view.rerender(<HomeScreen />);
    expect(screen.getByText("Approval needed on 3 cases")).toBeTruthy();
  });

  test("no open case is a zero, not highlighted", async () => {
    mockSecurityCounts.current = securityCountsWith({
      isAvailable: true,
      openCount: 0,
      awaitingApprovalCount: 0,
    });

    await render(<HomeScreen />);

    const count: RenderedElement = screen.getByTestId(
      "home-row-security-cases-count",
    );
    expect(count.props.children).toBe("0");
    expect(flatStyle(count).color).toBe(lightColors.textSecondary);
  });

  test.each([
    ["still loading", { isLoading: true }],
    ["failed", { isError: true }],
  ])(
    "a count %s is a placeholder, never a zero, and the other counts stay",
    async (_state: string, overrides: Partial<SecurityCaseCounts>) => {
      mockSecurityCounts.current = securityCountsWith({
        isAvailable: true,
        openCount: undefined,
        awaitingApprovalCount: 2,
        ...overrides,
      });

      await render(<HomeScreen />);

      expect(
        screen.getByTestId("home-row-security-cases-count").props.children,
      ).toBe("--");
      expect(screen.queryByText(/^Approval needed on/)).toBeNull();
      expect(
        screen.getByTestId("home-tile-incidents-count").props.children,
      ).toBe("2");
    },
  );

  test("a press is felt, then opens the open cases in the Inbox", async () => {
    mockSecurityCounts.current = securityCountsWith({
      isAvailable: true,
      openCount: 4,
      awaitingApprovalCount: 0,
    });
    await render(<HomeScreen />);

    await fireEvent.press(screen.getByTestId("home-row-security-cases"));

    expect(mockLightImpact).toHaveBeenCalled();
    expect(mockNavigate).toHaveBeenCalledWith("Inbox", {
      screen: "InboxList",
      params: { initialView: "security", initialCaseFilter: "open" },
    });
  });

  test("tells a screen reader the count and where the row goes", async () => {
    mockSecurityCounts.current = securityCountsWith({
      isAvailable: true,
      openCount: 4,
      awaitingApprovalCount: 0,
    });

    await render(<HomeScreen />);

    const row: RenderedElement = screen.getByRole("button", {
      name: "4 Open security cases. Tap to view.",
    });
    expect(row.props.accessibilityHint).toBe(
      "Opens the open security cases in the inbox",
    );
  });

  test("pull to refresh asks for the security counts again too", async () => {
    mockSecurityCounts.current = securityCountsWith({
      isAvailable: true,
      openCount: 4,
      awaitingApprovalCount: 0,
    });
    await render(<HomeScreen />);

    await act(async () => {
      await screen
        .getByTestId("home-scroll")
        .props.refreshControl.props.onRefresh();
    });

    expect(mockSecurityRefetch).toHaveBeenCalled();
  });
});
describe("Home half open on a table", () => {
  /*
   * A foldable half closed on a table: the upper half stands up to be read,
   * the lower half lies flat to be tapped. Home splits on the fold - what
   * needs the reader above it, the rows that open lists below it - and each
   * half scrolls on its own, so no card or row lies in the crease. In every
   * other posture Home is the one scroll it always was.
   */
  const BAR: number = 64;
  const INSETS: { top: number; right: number; bottom: number; left: number } = {
    top: 0,
    right: 0,
    bottom: 0,
    left: 0,
  };

  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockCounts.current = countsWith({ incidentCount: 2, alertCount: 1 });
    mockOnCall.current = onCallOnDuty();
  });

  afterEach(() => {
    resetWindowSize();
  });

  async function renderFolded(
    size: { width: number; height: number },
    source: TestPostureSource,
  ): Promise<void> {
    setWindowSize(size);
    await render(
      <SafeAreaInsetsContext.Provider value={INSETS}>
        <WindowLayoutProvider postureSource={source}>
          <HeaderHeightContext.Provider value={BAR}>
            <HomeScreen />
          </HeaderHeightContext.Provider>
        </WindowLayoutProvider>
      </SafeAreaInsetsContext.Provider>,
    );
  }

  function styleOf(testID: string): Record<string, unknown> {
    return (StyleSheet.flatten(screen.getByTestId(testID).props.style) ??
      {}) as Record<string, unknown>;
  }

  test("the unfolded phone on its side: the counts and the on-call card above the fold, health and episodes below it", async () => {
    const size: { width: number; height: number } =
      TEST_WINDOWS.innerScreenOnItsSide;
    await renderFolded(
      size,
      createTestPostureSource(tabletopReport(size, 442)),
    );

    expect(styleOf("home-fold-above").height).toBe(
      442 - TABLETOP_FOLD_GAP / 2 - BAR,
    );
    expect(styleOf("home-fold-gap").height).toBe(TABLETOP_FOLD_GAP);
    expect(screen.getByTestId("home-fold-fold-line")).toBeTruthy();

    const above: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("home-above-fold");
    const below: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("home-below-fold");
    expect(within(above).getByTestId("home-tile-incidents")).toBeTruthy();
    expect(within(above).getByTestId("home-tile-alerts")).toBeTruthy();
    expect(within(above).getByTestId("home-oncall-card")).toBeTruthy();
    expect(within(below).getByTestId("home-service-health")).toBeTruthy();
    expect(within(below).getByTestId("home-grouped-events")).toBeTruthy();
    expect(within(above).queryByTestId("home-service-health")).toBeNull();
    expect(within(below).queryByTestId("home-oncall-card")).toBeNull();

    // The one scroll is gone, and so is the greeting: half a screen has no room for it.
    expect(screen.queryByTestId("home-scroll")).toBeNull();
    expect(screen.queryByText("Overview")).toBeNull();
  });

  test("a wide half sets its two sections side by side, and the on-call card heads its column like the counts", async () => {
    const size: { width: number; height: number } =
      TEST_WINDOWS.innerScreenOnItsSide;
    await renderFolded(
      size,
      createTestPostureSource(tabletopReport(size, 442)),
    );

    expect(styleOf("home-response")).toMatchObject({ flexDirection: "row" });
    expect(styleOf("home-health")).toMatchObject({ flexDirection: "row" });
    const onCall: ReturnType<typeof screen.getByTestId> = screen.getByTestId(
      "home-oncall-section",
    );
    expect(within(onCall).getByText("On-Call")).toBeTruthy();
    expect(within(onCall).getByTestId("home-oncall-card")).toBeTruthy();
  });

  test("Needs response now lies below the fold, under the hand, and leaves the counts and on-call card above it", async () => {
    mockUrgentItems.current = [
      {
        kind: "incident",
        id: "inc-42",
        projectId: "proj-1",
        number: "INC-42",
        title: "Checkout API 500s",
        stateName: "Created",
        stateColor: "#ef4444",
        isAcknowledged: false,
        severityName: "Critical",
        severityColor: "#b42318",
      },
    ];
    try {
      const size: { width: number; height: number } = {
        width: 412,
        height: 914,
      };
      await renderFolded(
        size,
        createTestPostureSource(tabletopReport(size, 457)),
      );

      const above: ReturnType<typeof screen.getByTestId> =
        screen.getByTestId("home-above-fold");
      const below: ReturnType<typeof screen.getByTestId> =
        screen.getByTestId("home-below-fold");
      expect(within(below).getByTestId("home-urgent-section")).toBeTruthy();
      expect(within(below).getByText("Checkout API 500s")).toBeTruthy();
      expect(within(above).queryByTestId("home-urgent-section")).toBeNull();
      expect(within(above).getByTestId("home-tile-incidents")).toBeTruthy();
      expect(within(above).getByTestId("home-oncall-card")).toBeTruthy();
      // It leads the half, so it needs no gap above it of its own.
      expect(styleOf("home-urgent-section")).toMatchObject({ marginTop: 0 });
      expect(within(below).getByTestId("home-service-health")).toBeTruthy();
    } finally {
      mockUrgentItems.current = [];
    }
  });

  test("a Galaxy Z Flip half open: one column in each half, and no extra heading", async () => {
    const size: { width: number; height: number } = { width: 412, height: 914 };
    await renderFolded(
      size,
      createTestPostureSource(tabletopReport(size, 457)),
    );

    expect(styleOf("home-response")).toMatchObject({
      flexDirection: "column",
    });
    expect(styleOf("home-health")).toMatchObject({ flexDirection: "column" });
    expect(screen.queryByTestId("home-oncall-section")).toBeNull();
    expect(
      within(screen.getByTestId("home-above-fold")).getByTestId(
        "home-oncall-card",
      ),
    ).toBeTruthy();
    // 20-point gutters, as on any phone.
    expect(
      StyleSheet.flatten(
        screen.getByTestId("home-above-fold").props.contentContainerStyle,
      ),
    ).toMatchObject({ paddingLeft: 20, paddingRight: 20 });
  });

  test("only the half below the fold makes room for the tab bar floating over it", async () => {
    const size: { width: number; height: number } =
      TEST_WINDOWS.innerScreenOnItsSide;
    await renderFolded(
      size,
      createTestPostureSource(tabletopReport(size, 442)),
    );

    expect(
      StyleSheet.flatten(
        screen.getByTestId("home-above-fold").props.contentContainerStyle,
      ),
    ).toMatchObject({ paddingBottom: getScreenBottomPadding(0, false) });
    expect(
      StyleSheet.flatten(
        screen.getByTestId("home-below-fold").props.contentContainerStyle,
      ),
    ).toMatchObject({ paddingBottom: getScreenBottomPadding(0, true) });
  });

  test("an SSO prompt stands above the fold, first", async () => {
    mockProjects.current = [makeProject({ requireSsoForLogin: true })];
    const size: { width: number; height: number } =
      TEST_WINDOWS.innerScreenOnItsSide;
    await renderFolded(
      size,
      createTestPostureSource(tabletopReport(size, 442)),
    );

    expect(
      await within(screen.getByTestId("home-above-fold")).findByTestId(
        "home-sso-banner",
      ),
    ).toBeTruthy();
  });

  test("pulling either half refreshes all of Home, and only the half pulled shows its spinner", async () => {
    const refetch: jest.Mock = jest.fn(async () => {
      return undefined;
    });
    mockCounts.current = countsWith({
      refetch: refetch as unknown as () => Promise<void>,
    });
    const size: { width: number; height: number } =
      TEST_WINDOWS.innerScreenOnItsSide;
    await renderFolded(
      size,
      createTestPostureSource(tabletopReport(size, 442)),
    );

    let finish: () => void = (): void => {
      // Set below.
    };
    refetch.mockImplementationOnce(() => {
      return new Promise<void>((resolve: () => void) => {
        finish = resolve;
      });
    });

    let pull: Promise<void> = Promise.resolve();
    await act(async () => {
      pull = screen
        .getByTestId("home-below-fold")
        .props.refreshControl.props.onRefresh();
      await Promise.resolve();
    });

    expect(
      screen.getByTestId("home-below-fold").props.refreshControl.props
        .refreshing,
    ).toBe(true);
    expect(
      screen.getByTestId("home-above-fold").props.refreshControl.props
        .refreshing,
    ).toBe(false);

    await act(async () => {
      finish();
      await pull;
    });

    expect(refetch).toHaveBeenCalledTimes(1);
    expect(mockRefreshProjects).toHaveBeenCalled();
    expect(
      screen.getByTestId("home-below-fold").props.refreshControl.props
        .refreshing,
    ).toBe(false);
  });

  /*
   * Nothing to tap yet: the projects are loading, there are none, or they
   * could not be loaded. What there is to read stands above the fold, off
   * the crease, and the half below stays empty - with no line on the
   * crease above an empty half.
   */
  function expectNothingBelowTheFold(): void {
    expect(screen.getByTestId("home-fold-below").props.children).toBeNull();
    expect(styleOf("home-fold-gap").height).toBe(TABLETOP_FOLD_GAP);
    expect(screen.queryByTestId("home-fold-fold-line")).toBeNull();
  }

  test("no projects: the message stands above the fold, and nothing lies below it", async () => {
    mockProjects.current = [];
    const size: { width: number; height: number } =
      TEST_WINDOWS.innerScreenOnItsSide;
    await renderFolded(
      size,
      createTestPostureSource(tabletopReport(size, 442)),
    );

    expect(
      within(screen.getByTestId("home-fold-above")).getByText(
        "No Projects Found",
      ),
    ).toBeTruthy();
    expectNothingBelowTheFold();
  });

  test("projects that could not be loaded: why, and Retry, above the fold", async () => {
    mockProjects.current = [];
    mockProjectLoadError.current = new Error("Network Error");
    const size: { width: number; height: number } =
      TEST_WINDOWS.innerScreenOnItsSide;
    await renderFolded(
      size,
      createTestPostureSource(tabletopReport(size, 442)),
    );

    const above: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("home-fold-above");
    expect(within(above).getByText("Could Not Load Projects")).toBeTruthy();
    expect(within(above).getByText("Retry")).toBeTruthy();
    expectNothingBelowTheFold();
  });

  test("projects still loading: the spinner above the fold", async () => {
    mockIsLoadingProjects.current = true;
    try {
      const size: { width: number; height: number } =
        TEST_WINDOWS.innerScreenOnItsSide;
      await renderFolded(
        size,
        createTestPostureSource(tabletopReport(size, 442)),
      );

      expect(
        within(screen.getByTestId("home-fold-above")).getByLabelText(
          "Loading your projects",
        ),
      ).toBeTruthy();
      expectNothingBelowTheFold();
    } finally {
      mockIsLoadingProjects.current = false;
    }
  });

  test.each([
    ["lying flat", flatReport(TEST_WINDOWS.innerScreenOnItsSide)],
    [
      "half open like a book",
      bookReport(TEST_WINDOWS.innerScreenOnItsSide, 552),
    ],
    ["with nothing reporting a posture", null],
  ])(
    "%s, Home is the one scroll it always was",
    async (_name: string, report: FoldReport | null) => {
      await renderFolded(
        TEST_WINDOWS.innerScreenOnItsSide,
        createTestPostureSource(report),
      );

      expect(screen.getByTestId("home-scroll")).toBeTruthy();
      expect(screen.getByText("Overview")).toBeTruthy();
      expect(screen.queryByTestId("home-fold")).toBeNull();
      expect(screen.queryByTestId("home-oncall-section")).toBeNull();
    },
  );

  test("half closing and opening flat again moves every card between the layouts, none lost", async () => {
    const size: { width: number; height: number } =
      TEST_WINDOWS.innerScreenOnItsSide;
    const source: TestPostureSource = createTestPostureSource(flatReport(size));
    await renderFolded(size, source);
    expect(screen.getByTestId("home-scroll")).toBeTruthy();

    await act(async () => {
      source.emit(tabletopReport(size, 442));
    });
    for (const id of [
      "home-tile-incidents",
      "home-tile-alerts",
      "home-oncall-card",
      "home-service-health",
      "home-grouped-events",
    ]) {
      expect(screen.getByTestId(id)).toBeTruthy();
    }
    expect(screen.getByTestId("home-tile-incidents-count")).toHaveTextContent(
      "2",
    );

    await act(async () => {
      source.emit(flatReport(size));
    });
    expect(screen.getByTestId("home-scroll")).toBeTruthy();
    expect(screen.getByTestId("home-tile-incidents-count")).toHaveTextContent(
      "2",
    );
  });
});

describe("Command-center upgrades on Home", () => {
  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockCounts.current = countsWith({ incidentCount: 2, alertCount: 1 });
    mockOnCall.current = onCallOnDuty();
    mockSecurityCounts.current = securityCountsWith();
    mockUrgentItems.current = [];
    mockNavigate.mockClear();
  });

  afterEach(() => {
    mockUrgentItems.current = [];
    resetProductsOffOnServer();
    resetWindowSize();
  });

  test("Declare button opens CreateIncident and hides when Incidents are off on server", async () => {
    await render(<HomeScreen />);

    await fireEvent.press(screen.getByTestId("home-declare-incident"));
    expect(mockNavigate).toHaveBeenCalledWith("Inbox", {
      screen: "CreateIncident",
    });

    jest
      .spyOn(ServerProductsApi, "fetchProductsOffOnServer")
      .mockResolvedValueOnce(new Set([AppProduct.Incidents]));
    await loadProductsOffOnServer("project-1");

    await render(<HomeScreen />);
    expect(screen.queryByTestId("home-declare-incident")).toBeNull();
  });

  test("Needs response now shows urgent incidents and alerts and opens them directly", async () => {
    mockUrgentItems.current = [
      {
        kind: "incident",
        id: "inc-42",
        projectId: "proj-1",
        number: "INC-42",
        title: "Checkout API 500s",
        stateName: "Created",
        stateColor: "#ef4444",
        isAcknowledged: false,
        severityName: "Critical",
        severityColor: "#b42318",
      },
      {
        kind: "alert",
        id: "alt-7",
        projectId: "proj-1",
        number: "ALT-7",
        title: "High CPU on worker-3",
        stateName: "Triggered",
        stateColor: "#f59e0b",
        isAcknowledged: false,
        severityName: "Major",
      },
    ];

    await render(<HomeScreen />);

    expect(screen.getByTestId("home-urgent-section")).toBeTruthy();
    expect(screen.getByText("Checkout API 500s")).toBeTruthy();
    expect(screen.getByText("High CPU on worker-3")).toBeTruthy();

    await fireEvent.press(screen.getByTestId("home-urgent-incident-inc-42"));
    expect(mockNavigate).toHaveBeenCalledWith("Inbox", {
      screen: "IncidentDetail",
      params: { incidentId: "inc-42", projectId: "proj-1" },
    });

    await fireEvent.press(screen.getByTestId("home-urgent-alert-alt-7"));
    expect(mockNavigate).toHaveBeenCalledWith("Inbox", {
      screen: "AlertDetail",
      params: { alertId: "alt-7", projectId: "proj-1" },
    });
  });

  test("security row accessibilityLabel announces approval subtitle when present", async () => {
    mockSecurityCounts.current = securityCountsWith({
      isAvailable: true,
      openCount: 4,
      awaitingApprovalCount: 2,
    });

    await render(<HomeScreen />);

    expect(
      screen.getByRole("button", {
        name: "4 Open security cases. Approval needed on 2 cases. Tap to view.",
      }),
    ).toBeTruthy();
  });

  test("collapses empty health column in two-column mode when monitors and grouped events are off", async () => {
    setWindowSize(TEST_WINDOWS.innerScreenOnItsSide);
    jest
      .spyOn(ServerProductsApi, "fetchProductsOffOnServer")
      .mockResolvedValueOnce(
        new Set([AppProduct.Monitors, AppProduct.Incidents, AppProduct.Alerts]),
      );
    await loadProductsOffOnServer("project-1");

    await render(<HomeScreen />);

    expect(screen.getByTestId("home-column-response")).toBeTruthy();
    expect(screen.queryByTestId("home-column-health")).toBeNull();
  });

  test("shows skeleton cards while loading projects and a freshness caption once counts settle", async () => {
    mockIsLoadingProjects.current = true;
    try {
      await render(<HomeScreen />);
      expect(screen.getByTestId("home-loading-skeleton")).toBeTruthy();
      expect(screen.getByLabelText("Loading your projects")).toBeTruthy();
    } finally {
      mockIsLoadingProjects.current = false;
    }

    await render(<HomeScreen />);
    expect(screen.getByTestId("home-freshness")).toHaveTextContent(
      "Updated just now",
    );
  });

  test("shows Active & upcoming maintenance under Service health when available and opens the maintenance list", async () => {
    mockMaintenanceSummary.current = maintenanceSummaryWith({
      isAvailable: true,
      ongoingCount: 1,
      upcomingCount: 2,
      totalActiveCount: 3,
    });
    try {
      await render(<HomeScreen />);

      expect(screen.getByTestId("home-row-scheduled-maintenance")).toBeTruthy();
      expect(
        screen.getByTestId("home-row-scheduled-maintenance-count"),
      ).toHaveTextContent("3");
      expect(screen.getByText("1 ongoing · 2 upcoming")).toBeTruthy();

      await fireEvent.press(
        screen.getByTestId("home-row-scheduled-maintenance"),
      );
      expect(mockNavigate).toHaveBeenCalledWith("Monitors", {
        screen: "ScheduledMaintenanceList",
        initial: false,
        params: { initialFilter: "all" },
      });
    } finally {
      mockMaintenanceSummary.current = maintenanceSummaryWith();
    }
  });

  test("hides Scheduled Maintenance row when unavailable", async () => {
    mockMaintenanceSummary.current = maintenanceSummaryWith({
      isAvailable: false,
    });

    await render(<HomeScreen />);

    expect(screen.queryByTestId("home-row-scheduled-maintenance")).toBeNull();
  });
});

describe("Searching from Home", () => {
  const RED: { r: number; g: number; b: number } = { r: 192, g: 38, b: 28 };

  beforeEach(() => {
    mockProjects.current = [makeProject()];
    mockProjectLoadError.current = null;
    mockOnCall.current = onCallOnDuty();
    mockColorScheme.current = "light";
    mockCounts.current = countsWith({ incidentCount: 1, monitorCount: 2 });
    mockSearchIncidents.current = [
      {
        projectId: "project-1",
        projectName: "Aurora Production",
        item: {
          _id: "incident-1",
          title: "Checkout API latency above threshold",
          incidentNumber: 1042,
          incidentNumberWithPrefix: "INC-1042",
          declaredAt: "2026-12-02T10:00:00.000Z",
          createdAt: "2026-12-02T10:00:00.000Z",
          currentIncidentState: { name: "Investigating", color: RED },
          incidentSeverity: { _id: "sev", name: "Critical", color: RED },
          monitors: [],
        },
      },
    ];
    mockSearchAlerts.current = [
      {
        projectId: "project-1",
        projectName: "Aurora Production",
        item: {
          _id: "alert-1",
          title: "Checkout error rate above 2%",
          alertNumber: 208,
          alertNumberWithPrefix: "ALT-208",
          createdAt: "2026-12-02T10:00:00.000Z",
          currentAlertState: { name: "Acknowledged", color: RED },
          alertSeverity: { _id: "sev", name: "Warning", color: RED },
          monitor: null,
        },
      },
    ];
    mockSearchMonitors.current = [
      {
        projectId: "project-1",
        projectName: "Aurora Production",
        item: {
          _id: "monitor-1",
          name: "Checkout API",
          monitorType: "Website",
          firstMeasuredAt: "2026-11-01T00:00:00.000Z",
          createdAt: "2026-11-01T00:00:00.000Z",
          currentMonitorStatus: {
            name: "Operational",
            color: { r: 8, g: 122, b: 74 },
            isOperationalState: true,
          },
        },
      },
    ];
  });

  afterEach(() => {
    resetProductsOffOnServer();
    jest.restoreAllMocks();
  });

  // Hidden, the overview is out of the screen reader's way as well.
  function overviewDisplay(): unknown {
    return StyleSheet.flatten(
      screen.getByTestId("home-columns", { includeHiddenElements: true }).props
        .style,
    ).display;
  }

  test("the field under the title names what it searches", async () => {
    await render(<HomeScreen />);

    expect(
      screen.getByLabelText("Search incidents, alerts and monitors"),
    ).toBeTruthy();
    expect(screen.queryByTestId("global-search-results")).toBeNull();
    expect(overviewDisplay()).toBe("flex");
  });

  test("a search takes the overview's place, and clearing it brings the overview back", async () => {
    await render(<HomeScreen />);

    await fireEvent.changeText(screen.getByTestId("home-search"), "checkout");

    expect(screen.getByTestId("global-search-results")).toBeTruthy();
    expect(
      screen.getByText("Checkout API latency above threshold"),
    ).toBeTruthy();
    expect(screen.getByText("Checkout error rate above 2%")).toBeTruthy();
    expect(screen.getByText("Checkout API")).toBeTruthy();
    expect(overviewDisplay()).toBe("none");
    expect(screen.queryByTestId("home-columns")).toBeNull();

    await fireEvent.changeText(screen.getByTestId("home-search"), "");

    expect(screen.queryByTestId("global-search-results")).toBeNull();
    expect(overviewDisplay()).toBe("flex");
  });

  test("spaces alone are not a search", async () => {
    await render(<HomeScreen />);

    await fireEvent.changeText(screen.getByTestId("home-search"), "   ");

    expect(screen.queryByTestId("global-search-results")).toBeNull();
    expect(overviewDisplay()).toBe("flex");
  });

  test("a result opens its record where the Inbox and Monitors tabs keep it", async () => {
    await render(<HomeScreen />);
    await fireEvent.changeText(screen.getByTestId("home-search"), "checkout");

    await fireEvent.press(
      screen.getByTestId("global-search-result-incident-incident-1"),
    );
    expect(mockNavigate).toHaveBeenLastCalledWith("Inbox", {
      screen: "IncidentDetail",
      params: { incidentId: "incident-1", projectId: "project-1" },
    });

    await fireEvent.press(
      screen.getByTestId("global-search-result-alert-alert-1"),
    );
    expect(mockNavigate).toHaveBeenLastCalledWith("Inbox", {
      screen: "AlertDetail",
      params: { alertId: "alert-1", projectId: "project-1" },
    });

    await fireEvent.press(
      screen.getByTestId("global-search-result-monitor-monitor-1"),
    );
    expect(mockNavigate).toHaveBeenLastCalledWith("Monitors", {
      screen: "MonitorDetail",
      initial: false,
      params: { monitorId: "monitor-1", projectId: "project-1" },
    });
    expect(mockLightImpact).toHaveBeenCalled();
  });

  test("a tap on a result is not spent closing the keyboard", async () => {
    await render(<HomeScreen />);

    expect(
      screen.getByTestId("home-scroll").props.keyboardShouldPersistTaps,
    ).toBe("handled");
  });

  test("with Monitors off on the server, the field and its results leave monitors out", async () => {
    jest
      .spyOn(ServerProductsApi, "fetchProductsOffOnServer")
      .mockResolvedValue(new Set([AppProduct.Monitors]));
    await loadProductsOffOnServer("project-1");

    await render(<HomeScreen />);

    expect(screen.getByLabelText("Search incidents and alerts")).toBeTruthy();

    await fireEvent.changeText(screen.getByTestId("home-search"), "checkout");

    expect(screen.queryByTestId("global-search-monitors")).toBeNull();
    expect(screen.getByTestId("global-search-incidents")).toBeTruthy();
  });
});
