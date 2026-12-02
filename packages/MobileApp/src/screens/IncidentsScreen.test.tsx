import React from "react";
import { Alert, StyleSheet } from "react-native";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react-native";
import { afterEach, describe, expect, test, beforeEach } from "@jest/globals";
import IncidentsScreen from "./IncidentsScreen";
import { ListPaneProvider, PaneStateScope } from "../navigation/paneState";
import {
  TEST_WINDOWS,
  resetWindowSize,
  setWindowSize,
} from "../__tests__/windowSize";
import { useAllProjectIncidents } from "../hooks/useAllProjectIncidents";
import { useAllProjectIncidentEpisodes } from "../hooks/useAllProjectIncidentEpisodes";
import { useAllProjectIncidentStates } from "../hooks/useAllProjectIncidentStates";
import {
  createQueryWrapper,
  createTestQueryClient,
  makeIncident,
  makeIncidentEpisode,
  makeIncidentState,
  makeNamedEntityWithColor,
} from "../__tests__/testSupport";
import { ThemeProvider, darkColors, lightColors } from "../theme";
import { ToastProvider } from "../components/Toast";
import { radius, spacing, typography } from "../theme/tokens";
import type {
  IncidentItem,
  IncidentState,
  ProjectIncidentEpisodeItem,
  ProjectIncidentItem,
} from "../api/types";

/*
 * The incidents list is the other half of the page a responder is woken by,
 * and it makes the same three claims the alerts list does - each of which a
 * regression could quietly invert:
 *
 *   - which incidents are still live. "Active" and "Resolved" are decided by
 *     the per-project state ids the account defines, never by the words in a
 *     state name: an account is free to call its resolved state anything, and
 *     equally free to call a live state "Resolved". Filing by name would hide
 *     a running outage under a heading nobody reads.
 *   - whether the incident opened is the incident tapped. The detail request
 *     is tenanted, so a row carrying another project's id reaches a 404 rather
 *     than the page - and this list is a fan-out across every project the
 *     responder belongs to.
 *   - whether a swipe-to-acknowledge actually landed. That is the one this
 *     file cares about most: the row springs back to where it was whether the
 *     request succeeded or failed, so a failure reported only as a haptic is
 *     indistinguishable, on a phone in a pocket, from success - while the
 *     escalation policy keeps paging a responder who believes they have it.
 *
 * The three hooks behind the screen have suites of their own; here they are
 * stand-ins whose state each test sets directly, because what is under test is
 * which screen a given hook state produces. The `mock` prefix is what lets
 * jest.mock's hoisted factories reach these holders.
 */

type IncidentsState = ReturnType<typeof useAllProjectIncidents>;
type EpisodesState = ReturnType<typeof useAllProjectIncidentEpisodes>;
type StatesState = ReturnType<typeof useAllProjectIncidentStates>;

const mockIncidents: { current: IncidentsState } = {
  current: {} as IncidentsState,
};
const mockEpisodes: { current: EpisodesState } = {
  current: {} as EpisodesState,
};
const mockStates: { current: StatesState } = { current: {} as StatesState };

const mockRefetchIncidents: jest.Mock = jest.fn(async () => {
  return undefined;
});
const mockRefetchEpisodes: jest.Mock = jest.fn(async () => {
  return undefined;
});
const mockChangeIncidentState: jest.Mock = jest.fn();
const mockNavigate: jest.Mock = jest.fn();
const mockRoute: {
  params:
    | {
        initialSegment?: "incidents" | "episodes";
        initialFilter?: "all" | "active" | "resolved";
      }
    | undefined;
} = { params: undefined };
const mockSuccessFeedback: jest.Mock = jest.fn();
const mockErrorFeedback: jest.Mock = jest.fn();

jest.mock("../hooks/useAllProjectIncidents", () => {
  return {
    useAllProjectIncidents: () => {
      return mockIncidents.current;
    },
  };
});

jest.mock("../hooks/useAllProjectIncidentEpisodes", () => {
  return {
    useAllProjectIncidentEpisodes: () => {
      return mockEpisodes.current;
    },
  };
});

jest.mock("../hooks/useAllProjectIncidentStates", () => {
  return {
    useAllProjectIncidentStates: () => {
      return mockStates.current;
    },
  };
});

/*
 * Reached through a wrapper rather than handed over directly, because
 * jest.mock's factory is hoisted above the const declarations above it and
 * would otherwise read them in their temporal dead zone.
 */
jest.mock("../api/incidents", () => {
  return {
    changeIncidentState: (
      projectId: string,
      incidentId: string,
      incidentStateId: string,
    ): Promise<void> => {
      return mockChangeIncidentState(projectId, incidentId, incidentStateId);
    },
  };
});

jest.mock("../hooks/useHaptics", () => {
  return {
    useHaptics: () => {
      return {
        successFeedback: mockSuccessFeedback,
        errorFeedback: mockErrorFeedback,
        lightImpact: jest.fn(),
        mediumImpact: jest.fn(),
        selectionFeedback: jest.fn(),
      };
    },
  };
});

jest.mock("../hooks/useScreenPadding", () => {
  return {
    useScreenPadding: () => {
      return 248;
    },
  };
});

let mockColorScheme: "light" | "dark" = "light";

/*
 * react-native exposes useColorScheme through a getter that cannot be spied
 * on, so the module behind it is replaced. Light unless a test says otherwise.
 */
jest.mock("react-native/Libraries/Utilities/useColorScheme", () => {
  return {
    __esModule: true,
    default: (): "light" | "dark" => {
      return mockColorScheme;
    },
  };
});

jest.mock("@react-navigation/native", () => {
  return {
    useRoute: () => {
      return mockRoute;
    },
    useNavigation: () => {
      return { navigate: mockNavigate };
    },
  };
});

/*
 * Alert.alert is a native call. Spied once at module scope rather than
 * re-spied per test so that each test is asserting against the same fake;
 * jest.config's `clearMocks` empties its call log between tests on its own.
 */
const mockAlertDialog: jest.SpyInstance = jest
  .spyOn(Alert, "alert")
  .mockImplementation((): void => {
    return undefined;
  });

/*
 * State ids and state names are deliberately pulled apart in these fixtures.
 * Nothing here is called "Active" or "Resolved", so any such word the tests
 * find on screen can only be a section heading the screen itself decided on -
 * and the two tests that DO name a state after a section prove the naming is
 * ignored.
 */
const PROJECT_ID: string = "project-1";
const CREATED_STATE_ID: string = "incident-state-created";
const ACKNOWLEDGED_STATE_ID: string = "incident-state-acknowledged";
const RESOLVED_STATE_ID: string = "incident-state-resolved";

const ACTIVE_INCIDENT_LABEL: string =
  "Incident #7, Checkout is down. State: Created. Severity: Critical.";

function projectStates(): IncidentState[] {
  return [
    makeIncidentState({
      _id: CREATED_STATE_ID,
      name: "Created",
      isCreatedState: true,
      order: 1,
    }),
    makeIncidentState({
      _id: ACKNOWLEDGED_STATE_ID,
      name: "Taken",
      isCreatedState: false,
      isAcknowledgedState: true,
      order: 2,
    }),
    makeIncidentState({
      _id: RESOLVED_STATE_ID,
      name: "Closed out",
      isCreatedState: false,
      isResolvedState: true,
      order: 3,
    }),
  ];
}

function wrapIncident(item: IncidentItem): ProjectIncidentItem {
  return { item, projectId: PROJECT_ID, projectName: "Acme Production" };
}

function activeIncident(): ProjectIncidentItem {
  return wrapIncident(
    makeIncident({
      _id: "incident-1",
      title: "Checkout is down",
      incidentNumber: 7,
      incidentNumberWithPrefix: "#7",
      currentIncidentState: makeNamedEntityWithColor({
        _id: CREATED_STATE_ID,
        name: "Created",
      }),
    }),
  );
}

function resolvedIncident(): ProjectIncidentItem {
  return wrapIncident(
    makeIncident({
      _id: "incident-2",
      title: "Search latency spike",
      description: "Search queries are slow across the EU cluster.",
      incidentNumber: 8,
      incidentNumberWithPrefix: "#8",
      currentIncidentState: makeNamedEntityWithColor({
        _id: RESOLVED_STATE_ID,
        name: "Closed out",
      }),
    }),
  );
}

function activeEpisode(): ProjectIncidentEpisodeItem {
  return {
    item: makeIncidentEpisode({
      currentIncidentState: makeNamedEntityWithColor({
        _id: CREATED_STATE_ID,
        name: "Created",
      }),
    }),
    projectId: PROJECT_ID,
    projectName: "Acme Production",
  };
}

test("embedding in Inbox removes the repeated page title without hiding search or episode navigation", async () => {
  mockIncidents.current = incidentsWith({ items: [activeIncident()] });
  await render(<IncidentsScreen embedded />, {
    wrapper: createQueryWrapper(createTestQueryClient()),
  });
  expect(screen.queryByRole("header", { name: "Incidents" })).toBeNull();
  expect(screen.getByLabelText("Search incidents and episodes")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Episodes" })).toBeTruthy();
  expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
});

test("the search limit follows the loaded segment, even when a search has no matches", async () => {
  mockIncidents.current = incidentsWith({
    items: Array.from(
      { length: 100 },
      (_: unknown, index: number): ProjectIncidentItem => {
        return wrapIncident(makeIncident({ _id: `recent-incident-${index}` }));
      },
    ),
  });
  const view: Awaited<ReturnType<typeof render>> = await render(
    <IncidentsScreen />,
    { wrapper: createQueryWrapper(createTestQueryClient()) },
  );
  expect(
    screen.getByText("Search covers the 100 most recent incidents."),
  ).toBeTruthy();
  await fireEvent.changeText(
    screen.getByLabelText("Search incidents and episodes"),
    "no matching record",
  );
  expect(
    screen.getByText("Search covers the 100 most recent incidents."),
  ).toBeTruthy();
  await fireEvent.press(screen.getByRole("button", { name: "Episodes" }));
  expect(screen.queryByText(/Search covers the 100 most recent/)).toBeNull();
  mockEpisodes.current = episodesWith({
    items: Array.from(
      { length: 100 },
      (_: unknown, index: number): ProjectIncidentEpisodeItem => {
        return {
          ...activeEpisode(),
          item: makeIncidentEpisode({ _id: `recent-episode-${index}` }),
        };
      },
    ),
  });
  await view.rerender(<IncidentsScreen />);
  expect(
    screen.getByText("Search covers the 100 most recent episodes."),
  ).toBeTruthy();
  expect(
    screen.queryByText("Search covers the 100 most recent incidents."),
  ).toBeNull();
});

function incidentsWith(
  overrides: Partial<IncidentsState> = {},
): IncidentsState {
  return {
    items: [],
    isLoading: false,
    isError: false,
    refetch: mockRefetchIncidents as unknown as () => Promise<void>,
    ...overrides,
  };
}

function episodesWith(overrides: Partial<EpisodesState> = {}): EpisodesState {
  return {
    items: [],
    isLoading: false,
    isError: false,
    refetch: mockRefetchEpisodes as unknown as () => Promise<void>,
    ...overrides,
  };
}

function statesWith(states: IncidentState[] = projectStates()): StatesState {
  return {
    statesMap: new Map<string, IncidentState[]>([[PROJECT_ID, states]]),
    isLoading: false,
    isError: false,
  };
}

async function renderIncidentsScreen(): Promise<void> {
  await render(<IncidentsScreen />, {
    wrapper: createQueryWrapper(createTestQueryClient()),
  });
}

/*
 * A swipe cannot be delivered with `fireEvent`: the library refuses to
 * dispatch to a touch responder whose `onMoveShouldSetResponder` answers
 * false, and SwipeableCard's answers false until the drag is already past
 * 10pt - a condition only a delivered move can create. So the responder's own
 * handlers are invoked on the rendered host view, carrying the touch history
 * the real responder system would have attached.
 *
 * The history is load-bearing rather than decoration: PanResponder does not
 * read dx off the event, it accumulates it from the centroid of the touches
 * that moved, so a hand-built event with no touch bank produces a gesture of
 * zero distance and a test that passes whatever the screen does.
 */
interface PanHandlerProps {
  onMoveShouldSetResponder?: (event: unknown) => boolean;
  onResponderGrant?: (event: unknown) => void;
  onResponderMove?: (event: unknown) => void;
  onResponderRelease?: (event: unknown) => void;
}

interface TouchTrack {
  touchActive: boolean;
  startPageX: number;
  startPageY: number;
  startTimeStamp: number;
  currentPageX: number;
  currentPageY: number;
  currentTimeStamp: number;
  previousPageX: number;
  previousPageY: number;
  previousTimeStamp: number;
}

interface TouchEvent {
  touchHistory: {
    touchBank: TouchTrack[];
    numberActiveTouches: number;
    indexOfSingleActiveTouch: number;
    mostRecentTimeStamp: number;
  };
  nativeEvent: { touches: TouchTrack[] };
}

type RenderedElement = ReturnType<typeof screen.getByLabelText>;

const TOUCH_START_X: number = 200;
const TOUCH_Y: number = 300;

function touchAt(
  currentX: number,
  previousX: number,
  currentTimeStamp: number,
  previousTimeStamp: number,
): TouchEvent {
  const track: TouchTrack = {
    touchActive: true,
    startPageX: TOUCH_START_X,
    startPageY: TOUCH_Y,
    startTimeStamp: 100,
    currentPageX: currentX,
    currentPageY: TOUCH_Y,
    currentTimeStamp: currentTimeStamp,
    previousPageX: previousX,
    previousPageY: TOUCH_Y,
    previousTimeStamp: previousTimeStamp,
  };

  return {
    touchHistory: {
      touchBank: [track],
      numberActiveTouches: 1,
      indexOfSingleActiveTouch: 0,
      mostRecentTimeStamp: currentTimeStamp,
    },
    nativeEvent: { touches: [track] },
  };
}

/**
 * The nearest ancestor of a row (or the row itself) that SwipeableCard spread
 * its pan handlers onto - the foreground view that moves under the finger.
 *
 * `onMoveShouldSetResponder` is what tells the two responders on this row
 * apart. The card's own Pressable installs onResponderGrant/Move/Release too,
 * via Pressability, and it is the INNER of the two - so a search for those
 * finds the tap handler and drives a gesture that can never acknowledge
 * anything. Only PanResponder publishes a move-should-set handler.
 */
function findPannable(from: RenderedElement): RenderedElement {
  let current: RenderedElement | null = from;

  while (current) {
    const props: PanHandlerProps = current.props as PanHandlerProps;
    if (typeof props.onMoveShouldSetResponder === "function") {
      return current;
    }
    current = current.parent;
  }

  throw new Error("Nothing above this row carries the pan handlers.");
}

/**
 * One finger down on the row with `label`, dragged 120pt to the left - past
 * the 80pt threshold, which is the gesture that fires `rightAction` - and
 * lifted.
 */
async function swipeToAcknowledge(label: string): Promise<void> {
  const handlers: PanHandlerProps = findPannable(screen.getByLabelText(label))
    .props as PanHandlerProps;
  const dx: number = -120;

  await act(async (): Promise<void> => {
    handlers.onResponderGrant?.(
      touchAt(TOUCH_START_X, TOUCH_START_X, 100, 100),
    );
    handlers.onResponderMove?.(
      touchAt(TOUCH_START_X + dx, TOUCH_START_X, 200, 100),
    );
    handlers.onResponderRelease?.(
      touchAt(TOUCH_START_X + dx, TOUCH_START_X + dx, 300, 200),
    );
  });

  /*
   * Letting go starts the spring back to centre, which React Native's own jest
   * mock of the native driver reports finished on a 16ms timer, and the
   * acknowledge itself is several awaits deep. Waiting both out here keeps one
   * test's animation from completing inside the next one and leaves no timer
   * pending at teardown.
   */
  await act(async (): Promise<void> => {
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 50);
    });
  });
}

beforeEach(() => {
  mockColorScheme = "light";
  mockRoute.params = undefined;
  mockIncidents.current = incidentsWith();
  mockEpisodes.current = episodesWith();
  mockStates.current = statesWith();
  mockChangeIncidentState.mockResolvedValue(undefined);
  mockSuccessFeedback.mockResolvedValue(undefined);
  mockErrorFeedback.mockResolvedValue(undefined);
});

describe("What the screen shows before the incidents arrive", () => {
  test("a request still in flight gets skeletons, not an empty list", async () => {
    /*
     * "No incidents" and "we have not asked yet" are the same empty array, and
     * only one of them means the responder can put the phone down.
     */
    mockIncidents.current = incidentsWith({ isLoading: true });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getAllByLabelText("Loading content")).toHaveLength(3);
    });

    expect(screen.queryByText("No incidents")).toBeNull();
  });

  test("incidents already in hand are shown rather than replaced by skeletons", async () => {
    /*
     * A background refetch reports isLoading on a list the screen is already
     * holding. Blanking a live incident out to a skeleton every time the list
     * refreshes would be worse than showing a slightly stale row.
     */
    mockIncidents.current = incidentsWith({
      items: [activeIncident()],
      isLoading: true,
    });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    expect(screen.queryByLabelText("Loading content")).toBeNull();
  });

  test("the segmented control is reachable while the incidents load", async () => {
    /*
     * Episodes may well have answered when incidents have not, so the loading
     * screen keeps the switch rather than trapping the responder behind it.
     */
    mockIncidents.current = incidentsWith({ isLoading: true });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByText("Episodes")).toBeTruthy();
    });
  });
});

describe("What the screen shows when nothing came back", () => {
  test("a genuinely empty account is told it has no incidents", async () => {
    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByText("No incidents")).toBeTruthy();
    });

    expect(
      screen.getByText("Incidents in this project will appear here."),
    ).toBeTruthy();
  });

  test("a failed request is not dressed up as an empty account", async () => {
    mockIncidents.current = incidentsWith({ isError: true });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByText("Something went wrong")).toBeTruthy();
    });

    expect(
      screen.getByText(
        "Failed to load incidents. Pull to refresh or try again.",
      ),
    ).toBeTruthy();
    expect(screen.queryByText("No incidents")).toBeNull();
  });

  test("the failure offers a way to ask again", async () => {
    mockIncidents.current = incidentsWith({ isError: true });

    await renderIncidentsScreen();

    const retry: RenderedElement = await waitFor(() => {
      return screen.getByRole("button", { name: "Retry" });
    });

    fireEvent.press(retry);

    await waitFor(() => {
      expect(mockRefetchIncidents).toHaveBeenCalled();
    });
  });

  test("retrying on the episodes tab asks for episodes, not incidents", async () => {
    /*
     * One Retry button serves both tabs, and it used to be easy for it to
     * retry whichever list happened to be wired first. A responder who
     * retried episodes and got another incidents request would sit in front of
     * the same error forever.
     */
    mockEpisodes.current = episodesWith({ isError: true });

    await renderIncidentsScreen();

    fireEvent.press(screen.getByText("Episodes"));

    const retry: RenderedElement = await waitFor(() => {
      return screen.getByRole("button", { name: "Retry" });
    });

    fireEvent.press(retry);

    await waitFor(() => {
      expect(mockRefetchEpisodes).toHaveBeenCalled();
    });

    expect(mockRefetchIncidents).not.toHaveBeenCalled();
  });
});

describe("What the screen shows when incidents did arrive", () => {
  test("every incident in the list is on screen, described for a screen reader", async () => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    expect(
      screen.getByLabelText(
        "Incident #8, Search latency spike. State: Closed out. Severity: Critical.",
      ),
    ).toBeTruthy();
    expect(screen.queryByText("No incidents")).toBeNull();
  });

  test("an incident declared by hand, with no monitor attached, still renders", async () => {
    /*
     * `monitors` is typed as always present but is not: an incident declared
     * by a human carries none, and detaching the last one leaves the field off
     * the payload. A row that threw on it would take the whole SectionList
     * down and hide every other incident with it.
     */
    mockIncidents.current = incidentsWith({
      items: [
        wrapIncident(
          makeIncident({
            _id: "incident-9",
            title: "Declared by hand",
            incidentNumber: 9,
            incidentNumberWithPrefix: "#9",
            monitors: undefined,
            currentIncidentState: undefined,
            incidentSeverity: undefined,
          }),
        ),
      ],
    });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(
        screen.getByLabelText(
          "Incident #9, Declared by hand. State: unknown. Severity: unknown.",
        ),
      ).toBeTruthy();
    });
  });

  test("tapping an incident opens that incident in its own project", async () => {
    /*
     * Both halves matter. The detail request is tenanted, so a row that
     * carried the wrong projectId would open a 404 rather than the page - and
     * this list is a fan-out across every project the responder belongs to.
     */
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    fireEvent.press(screen.getByLabelText(ACTIVE_INCIDENT_LABEL));

    expect(mockNavigate).toHaveBeenCalledWith("IncidentDetail", {
      incidentId: "incident-1",
      projectId: PROJECT_ID,
    });
  });
});

describe("Active and Resolved are decided by state id, never by state name", () => {
  test("an incident in a state the project flags as resolved is filed under Resolved", async () => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByRole("header", { name: "Active" })).toBeTruthy();
    });

    /*
     * Neither fixture state is called "Resolved" - the resolved one is called
     * "Closed out" - so this heading is the screen's own verdict and not a
     * state name echoed back off a card.
     */
    expect(screen.getByRole("header", { name: "Resolved" })).toBeTruthy();
  });

  test("a live incident whose state is merely NAMED Resolved stays actionable", async () => {
    /*
     * An account may call a live state anything it likes, "Resolved"
     * included. Sectioning on the word would file a running outage under a
     * heading nobody reads and, worse, withdraw its Acknowledge action - the
     * swipe is only offered on rows the screen considers active, so the
     * responder would lose the fastest way to take the page.
     */
    mockIncidents.current = incidentsWith({
      items: [
        wrapIncident(
          makeIncident({
            _id: "incident-3",
            title: "Misleadingly named state",
            incidentNumber: 10,
            incidentNumberWithPrefix: "#10",
            currentIncidentState: makeNamedEntityWithColor({
              _id: "incident-state-live-but-oddly-named",
              name: "Resolved",
            }),
          }),
        ),
      ],
    });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByRole("header", { name: "Active" })).toBeTruthy();
    });

    expect(
      within(screen.getByTestId("swipe-action-right")).getByText("Acknowledge"),
    ).toBeTruthy();
  });

  test("a resolved incident whose state is named something else is still filed as resolved", async () => {
    /*
     * The converse, and the one that costs a responder time: an incident
     * nobody needs to look at, sitting at the top of the active list because
     * its state is called "Investigating".
     */
    mockIncidents.current = incidentsWith({
      items: [
        wrapIncident(
          makeIncident({
            _id: "incident-4",
            title: "Done, oddly named",
            incidentNumber: 11,
            incidentNumberWithPrefix: "#11",
            currentIncidentState: makeNamedEntityWithColor({
              _id: RESOLVED_STATE_ID,
              name: "Investigating",
            }),
          }),
        ),
      ],
    });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByRole("header", { name: "Resolved" })).toBeTruthy();
    });

    expect(screen.queryByRole("header", { name: "Active" })).toBeNull();
    /* A resolved row has nothing left to acknowledge. */
    expect(screen.queryByText("Acknowledge")).toBeNull();
  });

  test("a incident in a state placed after the resolved one is filed under Resolved too", async () => {
    /*
     * "Archived" sits after the project's resolved state and does not carry
     * the resolved flag. By the one resolved rule (utils/resolvedState) the
     * incident is over: filed under Resolved, with nothing to acknowledge.
     */
    mockStates.current = statesWith([
      ...projectStates(),
      makeIncidentState({
        _id: "incident-state-archived",
        name: "Archived",
        isCreatedState: false,
        order: 4,
      }),
    ]);
    mockIncidents.current = incidentsWith({
      items: [
        wrapIncident(
          makeIncident({
            _id: "incident-archived",
            title: "Archived outage",
            incidentNumber: 21,
            incidentNumberWithPrefix: "#21",
            currentIncidentState: makeNamedEntityWithColor({
              _id: "incident-state-archived",
              name: "Archived",
            }),
          }),
        ),
      ],
    });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByRole("header", { name: "Resolved" })).toBeTruthy();
    });

    expect(screen.queryByRole("header", { name: "Active" })).toBeNull();
    expect(screen.queryByText("Acknowledge")).toBeNull();
  });

  test("a heading is only drawn for a section that has incidents in it", async () => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByRole("header", { name: "Active" })).toBeTruthy();
    });

    expect(screen.queryByRole("header", { name: "Resolved" })).toBeNull();
  });

  test("incidents wait for state metadata before claiming active or resolved", async () => {
    mockStates.current = {
      ...statesWith(),
      statesMap: new Map(),
      isLoading: true,
    };
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });
    await renderIncidentsScreen();
    expect(screen.queryByRole("header", { name: "Active" })).toBeNull();
    expect(screen.queryByRole("header", { name: "Resolved" })).toBeNull();
    expect(screen.queryByText(/results?$/)).toBeNull();
    expect(screen.queryByText("Acknowledge")).toBeNull();
  });
});

describe("The episode link switches between incidents and episodes", () => {
  beforeEach(() => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    mockEpisodes.current = episodesWith({ items: [activeEpisode()] });
  });

  test("incidents are what the screen opens on", async () => {
    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    expect(screen.queryByText("Rolling checkout outage")).toBeNull();
  });

  test("choosing Episodes swaps the list for the episode list", async () => {
    await renderIncidentsScreen();

    fireEvent.press(screen.getByText("Episodes"));

    await waitFor(() => {
      expect(
        screen.getByLabelText(
          "Incident episode #2, Rolling checkout outage. State: Created. Severity: Critical.",
        ),
      ).toBeTruthy();
    });

    expect(screen.queryByLabelText(ACTIVE_INCIDENT_LABEL)).toBeNull();
  });

  test("choosing Incidents again brings the incidents back", async () => {
    await renderIncidentsScreen();

    fireEvent.press(screen.getByText("Episodes"));

    await waitFor(() => {
      expect(screen.getByText("Rolling checkout outage")).toBeTruthy();
    });

    fireEvent.press(screen.getByRole("button", { name: "Incidents" }));

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });
  });

  test("an empty episode list says so in its own words", async () => {
    mockEpisodes.current = episodesWith();

    await renderIncidentsScreen();

    fireEvent.press(screen.getByText("Episodes"));

    await waitFor(() => {
      expect(screen.getByText("No incident episodes")).toBeTruthy();
    });

    /* Not the incidents tab's empty state, which is about a different list. */
    expect(screen.queryByText("No incidents")).toBeNull();
  });

  test("tapping an episode opens that episode in its own project", async () => {
    await renderIncidentsScreen();

    fireEvent.press(screen.getByText("Episodes"));

    const episode: RenderedElement = await waitFor(() => {
      return screen.getByLabelText(
        "Incident episode #2, Rolling checkout outage. State: Created. Severity: Critical.",
      );
    });

    fireEvent.press(episode);

    expect(mockNavigate).toHaveBeenCalledWith("IncidentEpisodeDetail", {
      episodeId: "incident-episode-1",
      projectId: PROJECT_ID,
    });
  });
});

describe("Acknowledging every open incident at once", () => {
  /*
   * A storm opens several incidents together, and a responder who has seen
   * them all wants to tell the team in one press. Acknowledging stops each
   * one's on-call pages escalating, so it is asked for first, it takes only
   * incidents nobody has acknowledged yet, and how it went is said once.
   */
  function openIncident(id: string, title: string): ProjectIncidentItem {
    return wrapIncident(
      makeIncident({
        _id: id,
        title,
        currentIncidentState: makeNamedEntityWithColor({
          _id: CREATED_STATE_ID,
          name: "Created",
        }),
      }),
    );
  }

  function takenIncident(): ProjectIncidentItem {
    return wrapIncident(
      makeIncident({
        _id: "incident-taken",
        title: "Already taken",
        currentIncidentState: makeNamedEntityWithColor({
          _id: ACKNOWLEDGED_STATE_ID,
          name: "Taken",
        }),
      }),
    );
  }

  const ACK_ALL: RegExp = /^Acknowledge all \d+ unacknowledged incidents$/;

  type AlertButton = { text?: string; style?: string; onPress?: () => void };

  function lastAlertButtons(): Array<AlertButton> {
    const calls: Array<Array<unknown>> = mockAlertDialog.mock.calls;
    return (calls[calls.length - 1]![2] ?? []) as Array<AlertButton>;
  }

  // Renders the list; the function it returns draws the same tree again.
  async function renderWithToasts(): Promise<() => Promise<void>> {
    const QueryWrapper: React.ComponentType<{ children: React.ReactNode }> =
      createQueryWrapper(createTestQueryClient());
    // A new element each time: React skips one it has already drawn.
    const tree: () => React.JSX.Element = (): React.JSX.Element => {
      return (
        <QueryWrapper>
          <ToastProvider>
            <IncidentsScreen />
          </ToastProvider>
        </QueryWrapper>
      );
    };
    await render(tree());
    return async (): Promise<void> => {
      await screen.rerender(tree());
    };
  }

  async function confirm(): Promise<void> {
    const button: AlertButton | undefined = lastAlertButtons().find(
      (candidate: AlertButton) => {
        return candidate.text === "Acknowledge All";
      },
    );
    await act(async (): Promise<void> => {
      button!.onPress!();
      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 20);
      });
    });
  }

  beforeEach(() => {
    mockIncidents.current = incidentsWith({
      items: [
        openIncident("incident-a", "Checkout is down"),
        openIncident("incident-b", "Search is slow"),
        takenIncident(),
        resolvedIncident(),
      ],
    });
  });

  test("is offered on the Active heading, counting only incidents nobody has acknowledged", async () => {
    await renderWithToasts();

    const action: RenderedElement = await screen.findByRole("button", {
      name: ACK_ALL,
    });
    expect(action.props.accessibilityLabel).toBe(
      "Acknowledge all 2 unacknowledged incidents",
    );
    expect(
      within(screen.getByTestId("response-section-active")).getByText(
        "Acknowledge All",
      ),
    ).toBeTruthy();
  });

  test("is not offered for a single incident: its own row does the same", async () => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), takenIncident()],
    });

    await renderWithToasts();
    await screen.findByLabelText(ACTIVE_INCIDENT_LABEL);

    expect(screen.queryByRole("button", { name: ACK_ALL })).toBeNull();
  });

  test("asks first, naming how many and what acknowledging stops", async () => {
    await renderWithToasts();

    await fireEvent.press(await screen.findByRole("button", { name: ACK_ALL }));

    expect(mockAlertDialog).toHaveBeenCalledWith(
      "Acknowledge 2 incidents?",
      "Your team sees you are on each of them, and their on-call pages stop escalating.",
      expect.any(Array),
    );
    expect(
      lastAlertButtons().map((button: AlertButton) => {
        return [button.text, button.style];
      }),
    ).toEqual([
      ["Cancel", "cancel"],
      ["Acknowledge All", undefined],
    ]);
    expect(mockChangeIncidentState).not.toHaveBeenCalled();
  });

  test("once confirmed, acknowledges each, refreshes once and says so once", async () => {
    await renderWithToasts();

    await fireEvent.press(await screen.findByRole("button", { name: ACK_ALL }));
    await confirm();

    expect(
      mockChangeIncidentState.mock.calls
        .map((call: Array<unknown>) => {
          return call[1];
        })
        .sort(),
    ).toEqual(["incident-a", "incident-b"]);
    for (const call of mockChangeIncidentState.mock.calls) {
      expect(call[0]).toBe(PROJECT_ID);
      expect(call[2]).toBe(ACKNOWLEDGED_STATE_ID);
    }
    expect(mockRefetchIncidents).toHaveBeenCalledTimes(1);
    expect(mockSuccessFeedback).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("2 incidents acknowledged")).toBeTruthy();
  });

  test("one that fails is reported in a single alert, the rest still acknowledged", async () => {
    mockChangeIncidentState.mockImplementation(
      async (_project: string, incidentId: string): Promise<void> => {
        if (incidentId === "incident-b") {
          throw new Error("Request failed with status code 500");
        }
      },
    );
    await renderWithToasts();

    await fireEvent.press(await screen.findByRole("button", { name: ACK_ALL }));
    await confirm();

    expect(mockChangeIncidentState).toHaveBeenCalledTimes(2);
    expect(mockAlertDialog).toHaveBeenLastCalledWith(
      "Some incidents were not acknowledged",
      "1 of 2 incidents could not be acknowledged and is still unacknowledged.",
    );
    expect(mockErrorFeedback).toHaveBeenCalledTimes(1);
    expect(mockSuccessFeedback).not.toHaveBeenCalled();
    expect(mockRefetchIncidents).toHaveBeenCalledTimes(1);
  });

  test("a confirmation answered late sends only what is still waiting", async () => {
    const rerender: () => Promise<void> = await renderWithToasts();
    await fireEvent.press(await screen.findByRole("button", { name: ACK_ALL }));

    // While the question is open, somebody else takes "Search is slow".
    mockIncidents.current = incidentsWith({
      items: [
        openIncident("incident-a", "Checkout is down"),
        wrapIncident(
          makeIncident({
            _id: "incident-b",
            title: "Search is slow",
            currentIncidentState: makeNamedEntityWithColor({
              _id: ACKNOWLEDGED_STATE_ID,
              name: "Taken",
            }),
          }),
        ),
        resolvedIncident(),
      ],
    });
    await rerender();
    await confirm();

    expect(
      mockChangeIncidentState.mock.calls.map((call: Array<unknown>) => {
        return call[1];
      }),
    ).toEqual(["incident-a"]);
    expect(await screen.findByText("1 incident acknowledged")).toBeTruthy();
  });

  test("cancelling changes nothing", async () => {
    await renderWithToasts();

    await fireEvent.press(await screen.findByRole("button", { name: ACK_ALL }));
    const cancel: AlertButton | undefined = lastAlertButtons()[0];
    cancel?.onPress?.();

    expect(mockChangeIncidentState).not.toHaveBeenCalled();
    expect(mockRefetchIncidents).not.toHaveBeenCalled();
  });
});

describe("Swiping a row to acknowledge it", () => {
  beforeEach(() => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
  });

  test("the acknowledge reaches the server for that incident, in that project", async () => {
    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    await swipeToAcknowledge(ACTIVE_INCIDENT_LABEL);

    expect(mockChangeIncidentState).toHaveBeenCalledWith(
      PROJECT_ID,
      "incident-1",
      ACKNOWLEDGED_STATE_ID,
    );
  });

  test("a successful acknowledge confirms itself and re-asks the server", async () => {
    /*
     * The refetch is what makes the row show its new state; without it the
     * responder is looking at a list that still says the incident is
     * untouched.
     */
    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    await swipeToAcknowledge(ACTIVE_INCIDENT_LABEL);

    expect(mockSuccessFeedback).toHaveBeenCalled();
    expect(mockRefetchIncidents).toHaveBeenCalled();
    expect(mockAlertDialog).not.toHaveBeenCalled();
  });

  test("an acknowledge that never reached the server says so out loud", async () => {
    /*
     * This is the defect this suite exists for. The failure used to be
     * reported as an error haptic and nothing else, and the row springs back
     * to exactly where it was either way - so a responder holding the phone in
     * a pocket, or anyone who cannot feel or did not notice the buzz, was left
     * believing they had taken the page while the escalation policy went on
     * looking for somebody who would. A visible dialog is what the detail
     * screens already do for this same failure.
     */
    mockChangeIncidentState.mockRejectedValue(
      new Error("Network request failed"),
    );

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    await swipeToAcknowledge(ACTIVE_INCIDENT_LABEL);

    await waitFor(() => {
      expect(mockAlertDialog).toHaveBeenCalledWith(
        "Error",
        "Failed to acknowledge this incident. It is still unacknowledged.",
      );
    });
  });

  test("the failure keeps its haptic as well as its dialog", async () => {
    /*
     * The buzz is the faster of the two signals for a responder who can feel
     * it, so surfacing the failure visibly must not have cost them that.
     */
    mockChangeIncidentState.mockRejectedValue(
      new Error("Network request failed"),
    );

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    await swipeToAcknowledge(ACTIVE_INCIDENT_LABEL);

    await waitFor(() => {
      expect(mockErrorFeedback).toHaveBeenCalled();
    });

    expect(mockSuccessFeedback).not.toHaveBeenCalled();
  });

  test("a second attempt after a failure is reported just as loudly", async () => {
    /*
     * Nothing about the first failure is allowed to leave the screen quieter
     * the second time; a responder retrying a flaky connection needs the same
     * answer on every attempt.
     */
    mockChangeIncidentState.mockRejectedValue(
      new Error("Network request failed"),
    );

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    await swipeToAcknowledge(ACTIVE_INCIDENT_LABEL);
    await swipeToAcknowledge(ACTIVE_INCIDENT_LABEL);

    await waitFor(() => {
      expect(mockAlertDialog).toHaveBeenCalledTimes(2);
    });

    expect(mockChangeIncidentState).toHaveBeenCalledTimes(2);
  });

  test("an incident that is already acknowledged offers no acknowledge swipe", async () => {
    mockIncidents.current = incidentsWith({
      items: [
        wrapIncident(
          makeIncident({
            _id: "incident-5",
            title: "Already taken",
            incidentNumber: 12,
            incidentNumberWithPrefix: "#12",
            currentIncidentState: makeNamedEntityWithColor({
              _id: ACKNOWLEDGED_STATE_ID,
              name: "Taken",
            }),
          }),
        ),
      ],
    });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByText("Already taken")).toBeTruthy();
    });

    expect(screen.queryByText("Acknowledge")).toBeNull();
  });

  test("a project with no acknowledge state at all sends nothing", async () => {
    /*
     * The account is free to define states without an acknowledged one. There
     * is no id to move the incident to, so the row must offer nothing rather
     * than offer a swipe that quietly does nothing when it is used.
     */
    mockStates.current = statesWith([
      makeIncidentState({
        _id: CREATED_STATE_ID,
        name: "Created",
        isCreatedState: true,
        order: 1,
      }),
    ]);

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    expect(screen.queryByText("Acknowledge")).toBeNull();

    await swipeToAcknowledge(ACTIVE_INCIDENT_LABEL);

    expect(mockChangeIncidentState).not.toHaveBeenCalled();
    expect(mockAlertDialog).not.toHaveBeenCalled();
  });
});

describe("Searching and filtering the response inbox", () => {
  beforeEach(() => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });
    mockEpisodes.current = episodesWith({ items: [activeEpisode()] });
  });

  test("search combines title and project words regardless of case", async () => {
    await renderIncidentsScreen();
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "CHECKOUT acme",
    );
    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    expect(screen.queryByText("Search latency spike")).toBeNull();
  });

  test("a reference search works with the resolved filter and can be cleared", async () => {
    await renderIncidentsScreen();
    await fireEvent.press(
      screen.getByRole("button", { name: "Resolved only" }),
    );
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "#8",
    );
    expect(screen.getByText("Search latency spike")).toBeTruthy();
    expect(screen.queryByLabelText(ACTIVE_INCIDENT_LABEL)).toBeNull();
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "no matching title",
    );
    expect(screen.getByText("No matching incidents")).toBeTruthy();
    await fireEvent.press(
      screen.getByRole("button", { name: "Clear filters" }),
    );
    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    expect(screen.getByText("Search latency spike")).toBeTruthy();
    expect(
      screen.getByLabelText("Search incidents and episodes").props.value,
    ).toBe("");
  });

  test("a Home shortcut opens episodes directly and supports project search", async () => {
    mockRoute.params = { initialSegment: "episodes", initialFilter: "active" };
    await renderIncidentsScreen();
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "acme",
    );
    expect(screen.getByText("Rolling checkout outage")).toBeTruthy();
    expect(screen.queryByLabelText(ACTIVE_INCIDENT_LABEL)).toBeNull();
    expect(
      screen.getByRole("button", { name: "Active only" }).props
        .accessibilityState.selected,
    ).toBe(true);
  });

  test.each(["incidents", "episodes"] as const)(
    "an explicit %s shortcut clears an old search before showing its response queue",
    async (segment: "incidents" | "episodes") => {
      const view: Awaited<ReturnType<typeof render>> = await render(
        <IncidentsScreen />,
        { wrapper: createQueryWrapper(createTestQueryClient()) },
      );
      await fireEvent.changeText(
        screen.getByLabelText("Search incidents and episodes"),
        "no matching title",
      );
      expect(screen.getByText("No matching incidents")).toBeTruthy();
      mockRoute.params = { initialSegment: segment, initialFilter: "active" };
      await view.rerender(<IncidentsScreen />);
      expect(
        screen.getByLabelText("Search incidents and episodes").props.value,
      ).toBe("");
      expect(
        screen.getByRole("button", { name: "Active only" }).props
          .accessibilityState.selected,
      ).toBe(true);
      if (segment === "incidents") {
        expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
      } else {
        expect(screen.getByText("Rolling checkout outage")).toBeTruthy();
      }
    },
  );

  test("a normal rerender with unchanged route params preserves the reader's search", async () => {
    mockRoute.params = { initialSegment: "incidents", initialFilter: "active" };
    const view: Awaited<ReturnType<typeof render>> = await render(
      <IncidentsScreen />,
      { wrapper: createQueryWrapper(createTestQueryClient()) },
    );
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "no matching title",
    );
    await view.rerender(<IncidentsScreen />);
    expect(
      screen.getByLabelText("Search incidents and episodes").props.value,
    ).toBe("no matching title");
    expect(screen.getByText("No matching incidents")).toBeTruthy();
  });

  test("inbox, episode and empty results keep enough bottom space for the navigation", async () => {
    await renderIncidentsScreen();
    expect(
      screen.getByTestId("response-list").props.contentContainerStyle
        .paddingBottom,
    ).toBe(248);
    await fireEvent.press(screen.getByText("Episodes"));
    expect(
      screen.getByTestId("response-list").props.contentContainerStyle
        .paddingBottom,
    ).toBe(248);
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "not here",
    );
    expect(screen.getByText("No matching episodes")).toBeTruthy();
    expect(
      screen.getByTestId("response-list").props.contentContainerStyle
        .paddingBottom,
    ).toBe(248);
  });
});

describe("Filter totals and metadata recovery", () => {
  test("reports all matching records before pagination and resets a combined search/filter", async () => {
    mockIncidents.current = incidentsWith({
      items: [
        ...Array.from({ length: 25 }, (_: unknown, index: number) => {
          return {
            ...activeIncident(),
            item: {
              ...activeIncident().item,
              _id: `active-${index}`,
              title: `Checkout ${index}`,
            },
          };
        }),
        resolvedIncident(),
      ],
    });
    await renderIncidentsScreen();
    expect(screen.getByText("26 results")).toBeTruthy();
    expect(screen.getByText("25")).toBeTruthy();
    await fireEvent.press(screen.getByRole("button", { name: "Active only" }));
    expect(screen.getByText("25 results")).toBeTruthy();
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "Checkout 24",
    );
    expect(screen.getByText("1 result")).toBeTruthy();
    await fireEvent.press(
      screen.getByRole("button", { name: "Reset filters" }),
    );
    expect(screen.getByLabelText("Search incidents and episodes")).toHaveProp(
      "value",
      "",
    );
    expect(screen.getByText("26 results")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Reset filters" })).toBeNull();
  });

  test("episode totals follow their own state filter and reset", async () => {
    mockEpisodes.current = episodesWith({ items: [activeEpisode()] });
    await renderIncidentsScreen();
    await fireEvent.press(screen.getByRole("button", { name: "Episodes" }));
    expect(screen.getByText("1 result")).toBeTruthy();
    await fireEvent.press(
      screen.getByRole("button", { name: "Resolved only" }),
    );
    expect(screen.getByText("0 results")).toBeTruthy();
    await fireEvent.press(
      screen.getByRole("button", { name: "Reset filters" }),
    );
    expect(screen.getByText("1 result")).toBeTruthy();
  });

  test("failed state metadata has an explicit retry that refreshes states too", async () => {
    mockStates.current = {
      ...statesWith(),
      statesMap: new Map(),
      isError: true,
    };
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });
    const client: ReturnType<typeof createTestQueryClient> =
      createTestQueryClient();
    const retry: jest.SpyInstance = jest.spyOn(client, "refetchQueries");
    await render(<IncidentsScreen />, { wrapper: createQueryWrapper(client) });
    expect(
      screen.getByText(
        "Could not load incident states. Retry to see which incidents are active or resolved.",
      ),
    ).toBeTruthy();
    expect(screen.queryByRole("header", { name: "Active" })).toBeNull();
    expect(screen.queryByText("2 results")).toBeNull();
    await fireEvent.press(screen.getByRole("button", { name: "Retry" }));
    expect(retry).toHaveBeenCalledWith({
      queryKey: ["incident-states"],
      type: "active",
    });
    expect(mockRefetchIncidents).toHaveBeenCalledTimes(1);
  });
});

test("a state refresh failure keeps cached incidents readable with a retry notice", async () => {
  mockStates.current = { ...statesWith(), isError: true };
  mockIncidents.current = incidentsWith({
    items: [activeIncident(), resolvedIncident()],
  });
  await renderIncidentsScreen();
  expect(
    screen.getByText(
      "Could not refresh incident states. Showing last loaded states.",
    ),
  ).toBeTruthy();
  expect(screen.getByRole("header", { name: "Active" })).toBeTruthy();
  expect(screen.getByRole("header", { name: "Resolved" })).toBeTruthy();
  expect(screen.getByText("2 results")).toBeTruthy();
});

type Style = Record<string, unknown>;

function styleOf(element: RenderedElement): Style {
  return (StyleSheet.flatten(element.props.style) ?? {}) as Style;
}

function isSelected(element: RenderedElement): boolean | undefined {
  return (
    element.props.accessibilityState as { selected?: boolean } | undefined
  )?.selected;
}

async function renderIncidentsScreenDark(): Promise<void> {
  mockColorScheme = "dark";
  const QueryWrapper: ReturnType<typeof createQueryWrapper> =
    createQueryWrapper(createTestQueryClient());
  await render(<IncidentsScreen />, {
    wrapper: ({ children }: { children: React.ReactNode }) => {
      return (
        <ThemeProvider>
          <QueryWrapper>{children}</QueryWrapper>
        </ThemeProvider>
      );
    },
  });
}

describe("The incidents/episodes switch", () => {
  beforeEach(() => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    mockEpisodes.current = episodesWith({ items: [activeEpisode()] });
  });

  test("both views are always offered as buttons, with the current one selected", async () => {
    await renderIncidentsScreen();

    const itemsButton: RenderedElement = screen.getByRole("button", {
      name: "Incidents",
    });
    const episodesButton: RenderedElement = screen.getByRole("button", {
      name: "Episodes",
    });
    expect(isSelected(itemsButton)).toBe(true);
    expect(isSelected(episodesButton)).toBe(false);

    await fireEvent.press(episodesButton);

    expect(isSelected(screen.getByRole("button", { name: "Incidents" }))).toBe(
      false,
    );
    expect(isSelected(screen.getByRole("button", { name: "Episodes" }))).toBe(
      true,
    );
  });

  test("each half explains what it shows to a screen reader", async () => {
    await renderIncidentsScreen();

    expect(
      screen.getByRole("button", { name: "Incidents" }).props.accessibilityHint,
    ).toBe("Show individual incidents");
    expect(
      screen.getByRole("button", { name: "Episodes" }).props.accessibilityHint,
    ).toBe("Show related incidents grouped into episodes");
  });

  test("the switch toggles between individual incidents and episodes without redundant filler copy", async () => {
    await renderIncidentsScreen();

    expect(screen.queryByText("Each incident, listed on its own.")).toBeNull();
    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();

    await fireEvent.press(screen.getByRole("button", { name: "Episodes" }));

    expect(
      screen.queryByText("Related incidents, grouped into episodes."),
    ).toBeNull();
    expect(screen.queryByLabelText(ACTIVE_INCIDENT_LABEL)).toBeNull();
    expect(isSelected(screen.getByRole("button", { name: "Episodes" }))).toBe(
      true,
    );
  });

  test("choosing the view that is already showing changes nothing", async () => {
    await renderIncidentsScreen();

    await fireEvent.press(screen.getByRole("button", { name: "Incidents" }));

    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    expect(isSelected(screen.getByRole("button", { name: "Incidents" }))).toBe(
      true,
    );
  });

  test("a Home shortcut into episodes selects the Episodes half", async () => {
    mockRoute.params = { initialSegment: "episodes" };

    await renderIncidentsScreen();

    expect(isSelected(screen.getByRole("button", { name: "Episodes" }))).toBe(
      true,
    );
    expect(screen.queryByLabelText(ACTIVE_INCIDENT_LABEL)).toBeNull();
  });

  test("the switch is a 44-point track whose selected half is a raised card", async () => {
    await renderIncidentsScreen();

    expect(screen.getByTestId("response-view-switch")).toHaveStyle({
      backgroundColor: lightColors.backgroundTertiary,
      borderRadius: radius.md - 2,
      padding: 2,
    });
    const selected: RenderedElement = screen.getByTestId(
      "response-view-incidents",
    );
    const unselected: RenderedElement = screen.getByTestId(
      "response-view-episodes",
    );
    expect(selected).toHaveStyle({
      backgroundColor: lightColors.backgroundElevated,
      minHeight: 40,
    });
    /*
     * Each half is 40 points inside a 2-point inset, and answers to the
     * track's full 44: the inset is part of its target.
     */
    expect(selected.props.hitSlop).toEqual({ top: 2, bottom: 2 });
    expect(styleOf(selected).boxShadow).toEqual(expect.any(String));
    expect(unselected).toHaveStyle({ backgroundColor: "transparent" });
    expect(styleOf(unselected).boxShadow).toBeUndefined();
  });

  test("switching views keeps the search and the state filter", async () => {
    await renderIncidentsScreen();
    await fireEvent.press(screen.getByRole("button", { name: "Active only" }));
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "acme",
    );

    await fireEvent.press(screen.getByRole("button", { name: "Episodes" }));

    expect(
      screen.getByLabelText("Search incidents and episodes").props.value,
    ).toBe("acme");
    expect(
      isSelected(screen.getByRole("button", { name: "Active only" })),
    ).toBe(true);
    expect(screen.getByRole("button", { name: "Reset filters" })).toBeTruthy();
  });
});

describe("Section headings and their counts", () => {
  beforeEach(() => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });
  });

  test("each heading carries its own count beside it", async () => {
    await renderIncidentsScreen();

    const active: RenderedElement = screen.getByRole("header", {
      name: "Active",
    });
    const resolved: RenderedElement = screen.getByRole("header", {
      name: "Resolved",
    });
    /* Heading and count share one row, which the web build reads together. */
    expect(active.parent).toBe(
      screen.getByTestId("response-section-active-count").parent,
    );
    expect(resolved.parent).toBe(
      screen.getByTestId("response-section-resolved-count").parent,
    );
    expect(
      screen.getByTestId("response-section-active-count"),
    ).toHaveTextContent("1");
    expect(
      screen.getByTestId("response-section-resolved-count"),
    ).toHaveTextContent("1");
  });

  test("headings use the design system's headline style", async () => {
    await renderIncidentsScreen();

    expect(screen.getByRole("header", { name: "Active" })).toHaveStyle({
      fontSize: typography.headline.fontSize,
      fontWeight: "600",
      color: lightColors.textPrimary,
    });
  });

  test("the active count is tinted as needing attention, the resolved one is neutral", async () => {
    await renderIncidentsScreen();

    expect(screen.getByTestId("response-section-active-count")).toHaveStyle({
      backgroundColor: lightColors.statusErrorBg,
      borderRadius: radius.pill,
    });
    expect(screen.getByTestId("response-section-resolved-count")).toHaveStyle({
      backgroundColor: lightColors.backgroundTertiary,
      borderRadius: radius.pill,
    });
  });

  test("the count is the full section total, not the rendered page", async () => {
    mockIncidents.current = incidentsWith({
      items: Array.from({ length: 30 }, (_: unknown, index: number) => {
        return {
          ...activeIncident(),
          item: { ...activeIncident().item, _id: `active-${index}` },
        };
      }),
    });

    await renderIncidentsScreen();

    expect(
      screen.getByTestId("response-section-active-count"),
    ).toHaveTextContent("30");
    /* The list renders at most one page of rows at a time. */
    expect(
      screen.getAllByRole("button", { name: ACTIVE_INCIDENT_LABEL }).length,
    ).toBeLessThanOrEqual(20);
  });
});

describe("Filter chips and reset", () => {
  beforeEach(() => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });
  });

  test("there is nothing to reset until a filter is applied", async () => {
    await renderIncidentsScreen();

    expect(screen.queryByRole("button", { name: "Reset filters" })).toBeNull();
    expect(isSelected(screen.getByRole("button", { name: "All states" }))).toBe(
      true,
    );
  });

  test("Active only hides the resolved section, Resolved only hides the active one", async () => {
    await renderIncidentsScreen();

    await fireEvent.press(screen.getByRole("button", { name: "Active only" }));
    expect(screen.getByRole("header", { name: "Active" })).toBeTruthy();
    expect(screen.queryByRole("header", { name: "Resolved" })).toBeNull();
    expect(screen.getByText("1 result")).toBeTruthy();

    await fireEvent.press(
      screen.getByRole("button", { name: "Resolved only" }),
    );
    expect(screen.queryByRole("header", { name: "Active" })).toBeNull();
    expect(screen.getByRole("header", { name: "Resolved" })).toBeTruthy();
    expect(screen.getByText("Search latency spike")).toBeTruthy();
  });

  test("reset restores every section, the All chip and an empty search", async () => {
    await renderIncidentsScreen();
    await fireEvent.press(
      screen.getByRole("button", { name: "Resolved only" }),
    );
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "nothing like this",
    );
    expect(screen.getByText("No matching incidents")).toBeTruthy();

    await fireEvent.press(
      screen.getByRole("button", { name: "Reset filters" }),
    );

    expect(screen.getByRole("header", { name: "Active" })).toBeTruthy();
    expect(screen.getByRole("header", { name: "Resolved" })).toBeTruthy();
    expect(isSelected(screen.getByRole("button", { name: "All states" }))).toBe(
      true,
    );
    expect(
      screen.getByLabelText("Search incidents and episodes").props.value,
    ).toBe("");
    expect(screen.getByText("2 results")).toBeTruthy();
  });
});

describe("Empty and error states stay distinct", () => {
  test("an empty account says so, with nothing to retry or clear", async () => {
    await renderIncidentsScreen();

    expect(screen.getByText("No incidents")).toBeTruthy();
    expect(
      screen.getByText("Incidents in this project will appear here."),
    ).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Clear filters" })).toBeNull();
    expect(screen.queryByText("Something went wrong")).toBeNull();
    expect(screen.getByText("0 results")).toBeTruthy();
  });

  test("a filtered list with no matches offers to clear the filters instead", async () => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    await renderIncidentsScreen();

    await fireEvent.press(
      screen.getByRole("button", { name: "Resolved only" }),
    );

    expect(screen.getByText("No matching incidents")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Clear filters" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  test("a failure shows a retry, no result count and no empty-list copy", async () => {
    mockIncidents.current = incidentsWith({ isError: true });
    await renderIncidentsScreen();

    expect(screen.getByText("Something went wrong")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
    expect(screen.queryByText("No incidents")).toBeNull();
    expect(screen.queryByText(/results?$/)).toBeNull();
    expect(screen.queryByTestId("response-list")).toBeNull();
  });

  test("loading and error pages keep the gutter and the tab bar clearance", async () => {
    mockIncidents.current = incidentsWith({ isLoading: true });
    const view: Awaited<ReturnType<typeof render>> = await render(
      <IncidentsScreen />,
      { wrapper: createQueryWrapper(createTestQueryClient()) },
    );
    expect(screen.getByTestId("response-list-loading")).toBeTruthy();
    expect(
      screen.getByTestId("response-list-status").props.contentContainerStyle,
    ).toEqual(
      expect.objectContaining({ padding: spacing.xl, paddingBottom: 248 }),
    );
    expect(screen.getAllByLabelText("Loading content")).toHaveLength(3);
    for (const skeleton of screen.getAllByLabelText("Loading content")) {
      expect(skeleton).toHaveStyle({
        backgroundColor: lightColors.backgroundElevated,
        borderRadius: radius.lg,
      });
    }

    mockIncidents.current = incidentsWith({ isError: true });
    await view.rerender(<IncidentsScreen />);
    expect(screen.getByText("Something went wrong")).toBeTruthy();
    expect(
      screen.getByTestId("response-list-status").props.contentContainerStyle,
    ).toEqual(
      expect.objectContaining({ padding: spacing.xl, paddingBottom: 248 }),
    );
  });

  test("the list itself uses the screen gutter", async () => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    await renderIncidentsScreen();

    expect(
      screen.getByTestId("response-list").props.contentContainerStyle,
    ).toEqual(
      expect.objectContaining({ padding: spacing.xl, paddingBottom: 248 }),
    );
  });
});

describe("The acknowledge swipe as drawn", () => {
  beforeEach(() => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
  });

  test("the fill uses the success token and its label the inverse text token", async () => {
    await renderIncidentsScreen();

    expect(screen.getByTestId("swipe-action-right")).toHaveStyle({
      backgroundColor: lightColors.statusSuccess,
      borderRadius: radius.lg,
      bottom: spacing.md,
    });
    expect(
      within(screen.getByTestId("swipe-action-right")).getByText("Acknowledge"),
    ).toHaveStyle({
      color: lightColors.textInverse,
    });
  });

  test("a resolved row has no swipe panel behind it at all", async () => {
    mockIncidents.current = incidentsWith({ items: [resolvedIncident()] });
    await renderIncidentsScreen();

    expect(screen.queryByTestId("swipe-action-right")).toBeNull();
    expect(screen.queryByTestId("swipe-action-left")).toBeNull();
  });
});

describe("In dark mode", () => {
  beforeEach(() => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });
  });

  test("the canvas, headings, counts and cards read from the dark palette", async () => {
    await renderIncidentsScreenDark();

    expect(screen.getByRole("header", { name: "Active" })).toHaveStyle({
      color: darkColors.textPrimary,
    });
    expect(screen.getByTestId("response-section-active-count")).toHaveStyle({
      backgroundColor: darkColors.statusErrorBg,
    });
    expect(screen.getByTestId("response-section-resolved-count")).toHaveStyle({
      backgroundColor: darkColors.backgroundTertiary,
    });
    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toHaveStyle({
      backgroundColor: darkColors.backgroundElevated,
      borderColor: darkColors.borderSubtle,
      borderRadius: radius.lg,
      padding: spacing.lg,
    });
    expect(screen.getByTestId("response-screen")).toHaveStyle({
      backgroundColor: darkColors.backgroundPrimary,
    });
  });

  test("the view switch uses the dark track and raised segment", async () => {
    await renderIncidentsScreenDark();

    expect(screen.getByTestId("response-view-switch")).toHaveStyle({
      backgroundColor: darkColors.backgroundSecondary,
    });
    expect(screen.getByTestId("response-view-incidents")).toHaveStyle({
      backgroundColor: darkColors.backgroundTertiary,
    });
  });

  test("the acknowledge swipe keeps a readable label on the dark fill", async () => {
    await renderIncidentsScreenDark();

    expect(screen.getByTestId("swipe-action-right")).toHaveStyle({
      backgroundColor: darkColors.statusSuccess,
    });
    expect(
      within(screen.getByTestId("swipe-action-right")).getByText("Acknowledge"),
    ).toHaveStyle({
      color: darkColors.textInverse,
    });
  });

  test("nothing on the dark list is painted in light-palette white", async () => {
    await renderIncidentsScreenDark();

    const white: RenderedElement[] = screen.container.queryAll(
      (node: RenderedElement) => {
        if (!node.props.style) {
          return false;
        }
        const style: Style = styleOf(node);
        return [style.backgroundColor, style.color, style.borderColor].some(
          (value: unknown) => {
            return (
              typeof value === "string" &&
              ["#ffffff", "#fff", "white"].includes(value.toLowerCase())
            );
          },
        );
      },
    );
    expect(white).toHaveLength(0);
  });

  test("the empty state is drawn in dark tokens too", async () => {
    mockIncidents.current = incidentsWith();
    await renderIncidentsScreenDark();

    expect(screen.getByText("No incidents")).toHaveStyle({
      color: darkColors.textPrimary,
    });
  });

  test("the error state is drawn in dark tokens too", async () => {
    mockIncidents.current = incidentsWith({ isError: true });
    await renderIncidentsScreenDark();

    expect(screen.getByText("Something went wrong")).toHaveStyle({
      color: darkColors.textPrimary,
    });
  });
});

describe("The acknowledge swipe reads the order of the project's states (utils/acknowledgedState)", () => {
  /*
   * "Investigating" sits between the acknowledged state and the resolved
   * one, without the acknowledged flag. An incident in it has been
   * acknowledged, so the swipe - a move back up the list the server
   * refuses - is not offered. It used to be, because the row only asked
   * whether the incident sat in the acknowledged state itself.
   */
  const INVESTIGATING_STATE_ID: string = "incident-state-investigating";
  const LATER_ACKNOWLEDGED_STATE_ID: string = "incident-state-escalated";

  function statesWithInvestigating(): IncidentState[] {
    return [
      makeIncidentState({
        _id: CREATED_STATE_ID,
        name: "Created",
        isCreatedState: true,
        order: 1,
      }),
      makeIncidentState({
        _id: ACKNOWLEDGED_STATE_ID,
        name: "Taken",
        isCreatedState: false,
        isAcknowledgedState: true,
        order: 2,
      }),
      makeIncidentState({
        _id: INVESTIGATING_STATE_ID,
        name: "Investigating",
        isCreatedState: false,
        order: 3,
      }),
      makeIncidentState({
        _id: RESOLVED_STATE_ID,
        name: "Closed out",
        isCreatedState: false,
        isResolvedState: true,
        order: 4,
      }),
    ];
  }

  test("an incident in a state after the acknowledged one offers no acknowledge swipe, and stays active", async () => {
    mockStates.current = statesWith(statesWithInvestigating());
    mockIncidents.current = incidentsWith({
      items: [
        wrapIncident(
          makeIncident({
            _id: "incident-6",
            title: "Being looked at",
            incidentNumber: 13,
            incidentNumberWithPrefix: "#13",
            currentIncidentState: makeNamedEntityWithColor({
              _id: INVESTIGATING_STATE_ID,
              name: "Investigating",
            }),
          }),
        ),
      ],
    });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByText("Being looked at")).toBeTruthy();
    });

    expect(screen.getByRole("header", { name: "Active" })).toBeTruthy();
    expect(screen.queryByText("Acknowledge")).toBeNull();
  });

  test("the swipe moves an incident into the project's acknowledged state - the first flagged from the top - whatever order the states arrive in", async () => {
    mockStates.current = statesWith([
      makeIncidentState({
        _id: LATER_ACKNOWLEDGED_STATE_ID,
        name: "Escalated",
        isCreatedState: false,
        isAcknowledgedState: true,
        order: 3,
      }),
      ...statesWithInvestigating().filter((state: IncidentState) => {
        return state._id !== INVESTIGATING_STATE_ID;
      }),
    ]);
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });

    await renderIncidentsScreen();

    await waitFor(() => {
      expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    });

    await swipeToAcknowledge(ACTIVE_INCIDENT_LABEL);

    expect(mockChangeIncidentState).toHaveBeenCalledWith(
      PROJECT_ID,
      "incident-1",
      ACKNOWLEDGED_STATE_ID,
    );
  });
});

describe("Beside a detail pane, on a wide window", () => {
  function besideDetail(
    selection: { name: string; params?: Record<string, unknown> } | null,
  ): React.JSX.Element {
    return (
      <ListPaneProvider selection={selection}>
        <IncidentsScreen embedded />
      </ListPaneProvider>
    );
  }

  test("the incident open on the right is marked in the list, and only that one", async () => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });
    await render(
      besideDetail({
        name: "IncidentDetail",
        params: { incidentId: "incident-1", projectId: PROJECT_ID },
      }),
      { wrapper: createQueryWrapper(createTestQueryClient()) },
    );

    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeSelected();
    expect(
      screen.getByLabelText(
        "Incident #8, Search latency spike. State: Closed out. Severity: Critical.",
      ),
    ).not.toBeSelected();
  });

  test("an alert open on the right marks no incident", async () => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    await render(
      besideDetail({
        name: "AlertDetail",
        params: { alertId: "incident-1", projectId: PROJECT_ID },
      }),
      { wrapper: createQueryWrapper(createTestQueryClient()) },
    );

    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).not.toBeSelected();
  });

  test("rows open on the right, so they lose their forward chevron", async () => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    await render(besideDetail(null), {
      wrapper: createQueryWrapper(createTestQueryClient()),
    });

    expect(screen.queryAllByTestId("response-row-chevron")).toHaveLength(0);
  });

  test("an open episode is marked in the episodes view", async () => {
    mockEpisodes.current = episodesWith({ items: [activeEpisode()] });
    await render(
      besideDetail({
        name: "IncidentEpisodeDetail",
        params: { episodeId: activeEpisode().item._id, projectId: PROJECT_ID },
      }),
      { wrapper: createQueryWrapper(createTestQueryClient()) },
    );
    await fireEvent.press(screen.getByRole("button", { name: "Episodes" }));

    expect(
      screen
        .getAllByRole("button")
        .some((button: ReturnType<typeof screen.getByRole>): boolean => {
          return (
            button.props.accessibilityState?.selected === true &&
            String(button.props.accessibilityLabel).startsWith(
              "Incident episode",
            )
          );
        }),
    ).toBe(true);
  });

  test("on a phone the rows keep their chevrons and nothing is marked", async () => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    await renderIncidentsScreen();

    expect(
      screen.getAllByTestId("response-row-chevron").length,
    ).toBeGreaterThan(0);
    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).not.toBeSelected();
  });
});

describe("Drawn afresh in another pane after a fold", () => {
  /*
   * A fold moves the list between the stack and the list pane, which draws it
   * again from nothing. Its view state lives in the navigator's pane state,
   * so it comes back as the reader left it - and the route params it had
   * already applied are not applied a second time over the reader's changes.
   */
  function scoped(showList: boolean): React.JSX.Element {
    return (
      <PaneStateScope scope="inbox-list-route">
        {showList ? <IncidentsScreen embedded /> : null}
      </PaneStateScope>
    );
  }

  test("the search, the filter and the segment come back", async () => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });
    const view: Awaited<ReturnType<typeof render>> = await render(
      scoped(true),
      { wrapper: createQueryWrapper(createTestQueryClient()) },
    );

    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "checkout",
    );
    await fireEvent.press(screen.getByRole("button", { name: "Active only" }));
    await view.rerender(scoped(false));
    await view.rerender(scoped(true));

    expect(screen.getByLabelText("Search incidents and episodes")).toHaveProp(
      "value",
      "checkout",
    );
    expect(screen.getByRole("button", { name: "Active only" })).toBeSelected();
    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    expect(screen.queryByText("Search latency spike")).toBeNull();
  });

  test("params it already applied are not applied again over what the reader changed", async () => {
    mockRoute.params = { initialSegment: "incidents", initialFilter: "active" };
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    const view: Awaited<ReturnType<typeof render>> = await render(
      scoped(true),
      { wrapper: createQueryWrapper(createTestQueryClient()) },
    );
    expect(screen.getByRole("button", { name: "Active only" })).toBeSelected();

    await fireEvent.press(screen.getByRole("button", { name: "All states" }));
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "checkout",
    );
    await view.rerender(scoped(false));
    await view.rerender(scoped(true));

    expect(screen.getByRole("button", { name: "All states" })).toBeSelected();
    expect(screen.getByLabelText("Search incidents and episodes")).toHaveProp(
      "value",
      "checkout",
    );
  });

  test("new params - a Home shortcut, another tab - still apply", async () => {
    mockRoute.params = { initialSegment: "incidents", initialFilter: "active" };
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    const view: Awaited<ReturnType<typeof render>> = await render(
      scoped(true),
      { wrapper: createQueryWrapper(createTestQueryClient()) },
    );
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "checkout",
    );

    mockRoute.params = {
      initialSegment: "incidents",
      initialFilter: "resolved",
    };
    await view.rerender(scoped(false));
    await view.rerender(scoped(true));

    expect(
      screen.getByRole("button", { name: "Resolved only" }),
    ).toBeSelected();
    expect(screen.getByLabelText("Search incidents and episodes")).toHaveProp(
      "value",
      "",
    );
  });

  test("a different list (after a reset) starts afresh", async () => {
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    const view: Awaited<ReturnType<typeof render>> = await render(
      <PaneStateScope scope="first-list">
        <IncidentsScreen embedded />
      </PaneStateScope>,
      { wrapper: createQueryWrapper(createTestQueryClient()) },
    );
    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "checkout",
    );

    await view.rerender(
      <PaneStateScope scope="second-list">
        <IncidentsScreen embedded key="second" />
      </PaneStateScope>,
    );

    expect(screen.getByLabelText("Search incidents and episodes")).toHaveProp(
      "value",
      "",
    );
  });
});

describe("On a wide window", () => {
  afterEach(() => {
    resetWindowSize();
  });

  test("the list's content keeps to a readable width, centred in the pane", async () => {
    setWindowSize(TEST_WINDOWS.innerScreenOnItsSide);
    mockIncidents.current = incidentsWith({ items: [activeIncident()] });
    await renderIncidentsScreen();

    const gutter: number = (1104 - 80 - 720) / 2;
    expect(
      screen.getByTestId("response-list").props.contentContainerStyle,
    ).toEqual(
      expect.objectContaining({
        padding: spacing.xl,
        paddingLeft: gutter,
        paddingRight: gutter,
      }),
    );
  });
});

describe("Inbox quick resolve, sort, search & pagination (#11954)", () => {
  test("shows Quick Resolve on an acknowledged incident and transitions it to resolved", async () => {
    const acked: ProjectIncidentItem = wrapIncident(
      makeIncident({
        _id: "inc-ack",
        title: "Checkout latency",
        currentIncidentState: makeNamedEntityWithColor({
          _id: ACKNOWLEDGED_STATE_ID,
          name: "Acknowledged",
        }),
      }),
    );
    mockIncidents.current = incidentsWith({ items: [acked] });
    mockChangeIncidentState.mockResolvedValue(undefined);

    await renderIncidentsScreen();

    const resolveBtn: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("quick-resolve-incident-inc-ack");
    await fireEvent.press(resolveBtn);

    await waitFor(() => {
      expect(mockChangeIncidentState).toHaveBeenCalledWith(
        PROJECT_ID,
        "inc-ack",
        RESOLVED_STATE_ID,
      );
    });
  });

  test("searches descriptions, affected monitors, and severity names", async () => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident(), resolvedIncident()],
    });
    await renderIncidentsScreen();

    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "EU cluster",
    );
    expect(screen.getByText("Search latency spike")).toBeTruthy();
    expect(screen.queryByLabelText(ACTIVE_INCIDENT_LABEL)).toBeNull();

    await fireEvent.changeText(
      screen.getByLabelText("Search incidents and episodes"),
      "api.example.com",
    );
    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
  });

  test("cycles sort order between Newest, Oldest, and Severity", async () => {
    const olderCritical: ProjectIncidentItem = wrapIncident(
      makeIncident({
        _id: "inc-old",
        title: "Older critical",
        createdAt: "2026-08-29T09:00:00.000Z",
        declaredAt: "2026-08-29T09:00:00.000Z",
        incidentSeverity: makeNamedEntityWithColor({
          _id: "sev-1",
          name: "Critical",
        }),
      }),
    );
    const newerMinor: ProjectIncidentItem = wrapIncident(
      makeIncident({
        _id: "inc-new",
        title: "Newer minor",
        createdAt: "2026-08-30T11:00:00.000Z",
        declaredAt: "2026-08-30T11:00:00.000Z",
        incidentSeverity: makeNamedEntityWithColor({
          _id: "sev-3",
          name: "Minor",
        }),
      }),
    );
    mockIncidents.current = incidentsWith({
      items: [newerMinor, olderCritical],
    });
    await renderIncidentsScreen();

    const sortBtn: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("list-sort-button");
    expect(sortBtn.props.accessibilityLabel).toBe("Sort: Newest");

    await fireEvent.press(sortBtn);
    expect(
      screen.getByTestId("list-sort-button").props.accessibilityLabel,
    ).toBe("Sort: Oldest");

    await fireEvent.press(screen.getByTestId("list-sort-button"));
    expect(
      screen.getByTestId("list-sort-button").props.accessibilityLabel,
    ).toBe("Sort: Severity");
  });

  test("shows an inline refresh error banner while keeping cached incidents visible", async () => {
    mockIncidents.current = incidentsWith({
      items: [activeIncident()],
      isError: true,
    });
    await renderIncidentsScreen();

    expect(screen.getByLabelText(ACTIVE_INCIDENT_LABEL)).toBeTruthy();
    expect(
      screen.getByText(
        "Could not refresh incidents. Showing last loaded results.",
      ),
    ).toBeTruthy();
  });

  test("shows a Load more button when more incidents exist on the server", async () => {
    mockIncidents.current = {
      ...incidentsWith({ items: [activeIncident()] }),
      totalCount: 140,
      hasMore: true,
      isFetching: false,
    };
    await renderIncidentsScreen();

    expect(screen.getByTestId("list-load-more")).toBeTruthy();
    expect(screen.getByText("Showing 1 of 140 incidents")).toBeTruthy();
  });
});
