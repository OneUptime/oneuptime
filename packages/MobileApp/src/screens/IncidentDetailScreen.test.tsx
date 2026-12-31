import React from "react";
import { Alert, Linking, Share } from "react-native";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react-native";
import { describe, expect, test, beforeEach, afterEach } from "@jest/globals";
import * as passOnApi from "../api/onCallPassOn";
import type { OnCallPassOnPage } from "../api/onCallPassOn";
import * as observerApi from "../api/onCallObserverPages";
import type { OnCallObserverPage } from "../api/onCallObserverPages";
import type { QueryClient, UseQueryResult } from "@tanstack/react-query";
import IncidentDetailScreen from "./IncidentDetailScreen";
import {
  PAGE_AGAIN_ACTION_MIN_WIDTH,
  RESPONSE_ACTION_MIN_WIDTH,
} from "../components/ResponseDetailLayout";
import { ThemeProvider, darkColors, lightColors } from "../theme";
import { radius } from "../theme/tokens";
import * as incidentsApi from "../api/incidents";
import * as incidentNotesApi from "../api/incidentNotes";
import {
  createQueryWrapper,
  createTestQueryClient,
  makeFeedItem,
  makeIncident,
  makeIncidentState,
  makeNamedEntityWithColor,
  makeNote,
} from "../__tests__/testSupport";
import type {
  FeedItem,
  IncidentItem,
  IncidentState,
  NoteItem,
  StateTimelineItem,
} from "../api/types";
import type {
  IncidentPostmortem,
  PostmortemActionItem,
} from "../api/incidentPostmortem";

/*
 * The twin of AlertDetailScreen, and the screen a paged responder lands on
 * when the thing burning is an incident rather than an alert. Everything said
 * in AlertDetailScreen.test.tsx applies here, including the reason this suite
 * exists at all:
 *
 * the screen read only `data` and `isLoading` from useIncidentDetail, so an
 * expired token, a 502, a tunnel and an incident that really had been deleted
 * all ended at the same "Incident not found." - a sentence that tells a
 * responder the outage they were woken for is imaginary, with nothing to
 * press. Checkout was still down.
 *
 * The read hooks are faked because what is under test is which of their states
 * this screen turns into which sentence; useIncidentDetail.test.tsx owns how
 * the hooks reach those states. The QueryClient is real, because the
 * optimistic state write and its rollback are cache operations on a
 * hand-written key and faking the cache would leave them asserted against a
 * mock.
 */

const PROJECT_ID: string = "project-1";
const INCIDENT_ID: string = "incident-1";
const INCIDENT_QUERY_KEY: string[] = ["incident", PROJECT_ID, INCIDENT_ID];

type IncidentDetailState = UseQueryResult<IncidentItem | null, Error>;
type IncidentStatesState = UseQueryResult<IncidentState[], Error>;
type IncidentTimelineState = UseQueryResult<StateTimelineItem[], Error>;
type IncidentFeedState = UseQueryResult<FeedItem[], Error>;
type IncidentNotesState = UseQueryResult<NoteItem[], Error>;

const mockIncidentDetail: { current: IncidentDetailState } = {
  current: {} as IncidentDetailState,
};
const mockIncidentStates: { current: IncidentStatesState } = {
  current: {} as IncidentStatesState,
};
const mockIncidentTimeline: { current: IncidentTimelineState } = {
  current: {} as IncidentTimelineState,
};
const mockIncidentFeed: { current: IncidentFeedState } = {
  current: {} as IncidentFeedState,
};
const mockIncidentNotes: { current: IncidentNotesState } = {
  current: {} as IncidentNotesState,
};
// The postmortem reads nothing unless a test gives it something.
const mockPostmortem: {
  current: { data: IncidentPostmortem | null | undefined };
} = { current: { data: undefined } };
const mockPostmortemActionItems: {
  current: { data: Array<PostmortemActionItem> | null | undefined };
} = { current: { data: undefined } };

let mockSystemScheme: "light" | "dark" | null = "light";

/*
 * The theme reads the device appearance through this module; replacing it is
 * how the dark-mode tests below put the screen in dark mode.
 */
jest.mock("react-native/Libraries/Utilities/useColorScheme", () => {
  return {
    __esModule: true,
    default: (): "light" | "dark" | null => {
      return mockSystemScheme;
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

jest.mock("../hooks/useIncidentDetail", () => {
  return {
    useIncidentDetail: () => {
      return mockIncidentDetail.current;
    },
    useIncidentStates: () => {
      return mockIncidentStates.current;
    },
    useIncidentStateTimeline: () => {
      return mockIncidentTimeline.current;
    },
    useIncidentFeed: () => {
      return mockIncidentFeed.current;
    },
  };
});

jest.mock("../hooks/useIncidentPostmortem", () => {
  const refetch: () => Promise<undefined> = async () => {
    return undefined;
  };
  return {
    useIncidentPostmortem: () => {
      return { ...mockPostmortem.current, refetch };
    },
    useIncidentPostmortemActionItems: () => {
      return { ...mockPostmortemActionItems.current, refetch };
    },
  };
});

jest.mock("../hooks/useIncidentNotes", () => {
  return {
    useIncidentNotes: () => {
      return mockIncidentNotes.current;
    },
  };
});

jest.mock("../hooks/useIncidentPublicNotes", () => {
  return {
    useIncidentPublicNotes: () => {
      return {
        data: [],
        isLoading: false,
        isError: false,
        refetch: jest.fn(async () => {
          return undefined;
        }),
      };
    },
    useIncidentPublicNoteReach: () => {
      return {
        data: null,
        isLoading: false,
      };
    },
  };
});

jest.mock("../api/incidents", () => {
  return {
    changeIncidentState: jest.fn(),
  };
});

jest.mock("../api/incidentNotes", () => {
  return {
    createIncidentNote: jest.fn(),
  };
});

/*
 * Whether the signed-in person is being paged about it, for Escalate
 * (hooks/usePassOnAction.test.tsx owns how that works). Unless a test says,
 * the answer never comes: the screen renders as it always did, and nothing
 * updates it after a test has looked.
 */
const mockPassOnPages: { current: OnCallPassOnPage[] | null } = {
  current: null,
};

jest.mock("../api/onCallPassOn", () => {
  return {
    fetchOnCallPassOnPages: jest.fn(() => {
      return mockPassOnPages.current
        ? Promise.resolve(mockPassOnPages.current)
        : new Promise<never>(() => {
            // Never answers.
          });
    }),
    passOnOnCallPages: jest.fn(async () => {
      return [];
    }),
    acknowledgeOnCallPagesAgain: jest.fn(async () => {
      return 1;
    }),
  };
});

/*
 * Whether the signed-in person is paged about it as an observer, with a page
 * they can still say they have seen (hooks/useObserverPageAction.test.tsx
 * owns how that works). Unless a test says, they are not: the screen is as
 * it always was. Null is a question the server never answers.
 */
const mockObserverPages: { current: OnCallObserverPage[] | null } = {
  current: [],
};

jest.mock("../api/onCallObserverPages", () => {
  return {
    fetchOnCallObserverPages: jest.fn(() => {
      return mockObserverPages.current
        ? Promise.resolve(mockObserverPages.current)
        : new Promise<never>(() => {
            // Never answers.
          });
    }),
    markOnCallObserverPagesSeen: jest.fn(async () => {
      return 1;
    }),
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

const changeIncidentStateMock: jest.Mock =
  incidentsApi.changeIncidentState as unknown as jest.Mock;
const createIncidentNoteMock: jest.Mock =
  incidentNotesApi.createIncidentNote as unknown as jest.Mock;

const TRIAGE_STATE: IncidentState = makeIncidentState({
  _id: "incident-state-triage",
  name: "Triage",
  order: 1,
});
const ACKNOWLEDGED_STATE: IncidentState = makeIncidentState({
  _id: "incident-state-acknowledged",
  name: "Acknowledged",
  isCreatedState: false,
  isAcknowledgedState: true,
  order: 2,
});
const RESOLVED_STATE: IncidentState = makeIncidentState({
  _id: "incident-state-resolved",
  name: "Resolved",
  isCreatedState: false,
  isResolvedState: true,
  order: 3,
});
/*
 * A state the project placed after Resolved, without the resolved flag: by
 * the one resolved rule (utils/resolvedState) a record in it is resolved.
 */
const CLOSED_STATE: IncidentState = makeIncidentState({
  _id: "incident-state-closed",
  name: "Closed",
  isCreatedState: false,
  order: 4,
});

/**
 * A hook result in whatever state a test needs it in.
 *
 * Only the five fields this screen reads are filled in, which is also the
 * point: if the screen ever starts reading a sixth, the tests that drive it
 * through this helper will be the ones to say so.
 */
function queryState<TData>(
  overrides: Partial<UseQueryResult<TData, Error>> = {},
): UseQueryResult<TData, Error> {
  return {
    data: undefined,
    isLoading: false,
    isError: false,
    error: null,
    refetch: jest.fn(async () => {
      return undefined;
    }),
    ...overrides,
  } as unknown as UseQueryResult<TData, Error>;
}

/**
 * An incident in the state a responder is most likely to open one in: live,
 * unacknowledged, with a state whose name cannot be confused with the
 * "Created" and "Declared" labels in the details table.
 */
function makeLoadedIncident(
  overrides: Partial<IncidentItem> = {},
): IncidentItem {
  return makeIncident({
    _id: INCIDENT_ID,
    incidentNumberWithPrefix: "INC-7",
    currentIncidentState: makeNamedEntityWithColor({
      _id: TRIAGE_STATE._id,
      name: TRIAGE_STATE.name,
    }),
    ...overrides,
  });
}

type IncidentDetailProps = React.ComponentProps<typeof IncidentDetailScreen>;

const route: IncidentDetailProps["route"] = {
  key: "IncidentDetail-test",
  name: "IncidentDetail",
  params: { incidentId: INCIDENT_ID, projectId: PROJECT_ID },
} as IncidentDetailProps["route"];

const navigation: IncidentDetailProps["navigation"] =
  {} as IncidentDetailProps["navigation"];

function renderScreen(client: QueryClient): ReturnType<typeof render> {
  return render(
    <IncidentDetailScreen route={route} navigation={navigation} />,
    { wrapper: createQueryWrapper(client) },
  );
}

interface Deferred {
  promise: Promise<void>;
  settle: () => void;
}

/**
 * A request that is still in the air until the test says otherwise.
 *
 * The optimistic write and the disabled button only exist between the press
 * and the response, so a mock that resolves immediately never gives the test a
 * moment in which to look at them.
 */
function deferRequest(): Deferred {
  let settle: () => void = (): void => {
    return undefined;
  };

  const promise: Promise<void> = new Promise<void>((resolve: () => void) => {
    settle = resolve;
  });

  return { promise, settle };
}

/**
 * A client that keeps what is put into it by hand.
 *
 * createTestQueryClient sets gcTime to 0 so that one test's cache cannot
 * answer the next test's query, and that is right for the hook suites - but an
 * entry with no observer watching it is then collected on the very next tick.
 * The tests below seed the cache the way the real hook would have, press a
 * button, and read the entry back after an await, so for them the entry has to
 * outlive that tick. Nothing else about the client changes.
 */
function createSeedableClient(): QueryClient {
  const client: QueryClient = createTestQueryClient();
  client.setDefaultOptions({
    queries: { ...client.getDefaultOptions().queries, gcTime: Infinity },
  });
  return client;
}

describe("While the incident is still on its way", () => {
  beforeEach(() => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      isLoading: true,
    });
    mockIncidentStates.current = queryState<IncidentState[]>();
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>();
    mockIncidentNotes.current = queryState<NoteItem[]>();
  });

  test("the placeholder stands in and the screen makes no claim either way", async () => {
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByLabelText("Loading content")).toBeTruthy();
    expect(screen.queryByText("Incident not found")).toBeNull();
    expect(screen.queryByText("Something went wrong")).toBeNull();
  });
});

describe("An incident that loaded", () => {
  beforeEach(() => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident(),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
  });

  test("the number, the title, the state and the severity are all on the header", async () => {
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("INC-7")).toBeTruthy();
    expect(screen.getByText("Checkout is down")).toBeTruthy();
    expect(screen.getByText("Triage")).toBeTruthy();
    expect(screen.getByText("Critical")).toBeTruthy();
  });

  test("an incident whose number was never prefixed still shows its number", async () => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        incidentNumberWithPrefix: undefined as unknown as string,
        incidentNumber: 7,
      }),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("#7")).toBeTruthy();
  });

  test("the description and every monitor caught up in it are rendered", async () => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        monitors: [
          { _id: "monitor-1", name: "api.example.com" },
          { _id: "monitor-2", name: "checkout.example.com" },
        ],
      }),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(
      screen.getByText("Checkout returns 500 for every request."),
    ).toBeTruthy();
    expect(screen.getByText("Monitors")).toBeTruthy();
    expect(screen.getByText("api.example.com")).toBeTruthy();
    expect(screen.getByText("checkout.example.com")).toBeTruthy();
  });

  test("an incident declared by hand renders without a monitor row rather than throwing", async () => {
    /*
     * The type says `monitors` is always an array, the payload disagrees: an
     * incident declared by a human has none, and detaching the last one leaves
     * the field off the response entirely. This screen is what a page opens
     * on, so anything it throws is a blank screen where the outage should be.
     */
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        monitors: undefined as unknown as IncidentItem["monitors"],
      }),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("Checkout is down")).toBeTruthy();
    expect(screen.queryByText("Monitors")).toBeNull();
  });

  test("an incident that was never declared leaves the declared row off", async () => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        declaredAt: undefined as unknown as string,
      }),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.queryByText("Declared")).toBeNull();
    expect(screen.getByText("Created")).toBeTruthy();
  });

  test("an incident nobody has diagnosed says the root cause is missing rather than showing an empty card", async () => {
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("No root cause documented yet.")).toBeTruthy();
  });

  test("a root cause that was recorded is shown in place of that", async () => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        rootCause: "A bad deploy took the payments service with it.",
      }),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(
      screen.getByText("A bad deploy took the payments service with it."),
    ).toBeTruthy();
    expect(screen.queryByText("No root cause documented yet.")).toBeNull();
  });
});

describe("When the incident cannot be shown", () => {
  beforeEach(() => {
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
  });

  test("a request that failed offers another go instead of declaring the incident gone", async () => {
    /*
     * The heart of it. "Incident not found." was shown for every failure this
     * screen could suffer, and a responder who reads it stops looking for the
     * outage.
     */
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      isError: true,
      error: new Error("Request failed with status code 502"),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("Something went wrong")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
    expect(screen.queryByText("Incident not found")).toBeNull();
  });

  test("pressing Retry asks for the incident again", async () => {
    const refetch: jest.Mock = jest.fn(async () => {
      return undefined;
    });
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      isError: true,
      error: new Error("Network request failed"),
      refetch: refetch as unknown as IncidentDetailState["refetch"],
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    await fireEvent.press(screen.getByRole("button", { name: "Retry" }));

    await waitFor(() => {
      expect(refetch).toHaveBeenCalled();
    });
  });

  test("a request that succeeded and found nothing says the incident is gone, and offers nothing to retry", async () => {
    /*
     * `null`, not undefined: that is what `fetchIncidentById` resolves for an
     * incident that has been deleted, and react-query caches it as ordinary
     * settled data. This ending is therefore reached with no error at all, and
     * a Retry here would send the responder round a loop that can never come
     * out differently.
     */
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: null,
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("Incident not found")).toBeTruthy();
    expect(screen.queryByText("Something went wrong")).toBeNull();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  test("an error is a failure whatever it says, including one about undefined data", async () => {
    /*
     * The screen used to read the tail of the error message to decide whether
     * an incident was deleted, because react-query manufactures a "data is
     * undefined" failure when a query function resolves `undefined` - which is
     * how the api layer used to report a missing row. It reports `null` now, so
     * no error can mean "gone" any more, and the message is written out by hand
     * here ON PURPOSE: the assertion is that these words no longer steer the
     * screen anywhere. If message-sniffing ever comes back, this test fails.
     */
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      isError: true,
      error: new Error(
        'Query data cannot be undefined. ["incident"] data is undefined',
      ),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("Something went wrong")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
    expect(screen.queryByText("Incident not found")).toBeNull();
  });

  test("a refresh that fails leaves the incident that is already on screen alone", async () => {
    /*
     * Pull-to-refresh in a lift with no signal. What is in hand is stale by
     * seconds and worth far more than an apology page.
     */
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident(),
      isError: true,
      error: new Error("Network request failed"),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("Checkout is down")).toBeTruthy();
    expect(screen.queryByText("Something went wrong")).toBeNull();
    expect(screen.queryByText("Incident not found")).toBeNull();
  });
});

describe("The controls a responder is offered", () => {
  beforeEach(() => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident(),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
  });

  test("a live incident can be acknowledged or resolved", async () => {
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    ).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Resolve incident" }),
    ).toBeTruthy();
  });

  test("an incident that is already acknowledged is only offered Resolve", async () => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        currentIncidentState: makeNamedEntityWithColor({
          _id: ACKNOWLEDGED_STATE._id,
          name: ACKNOWLEDGED_STATE.name,
        }),
      }),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(
      screen.queryByRole("button", { name: "Acknowledge incident" }),
    ).toBeNull();
    expect(
      screen.getByRole("button", { name: "Resolve incident" }),
    ).toBeTruthy();
  });

  test("a resolved incident is offered nothing to press", async () => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        currentIncidentState: makeNamedEntityWithColor({
          _id: RESOLVED_STATE._id,
          name: RESOLVED_STATE.name,
        }),
      }),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(
      screen.queryByRole("button", { name: "Acknowledge incident" }),
    ).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Resolve incident" }),
    ).toBeNull();
    expect(screen.queryByText("Actions")).toBeNull();
  });

  test("a incident in a state placed after Resolved is offered nothing to press either", async () => {
    /*
     * "Closed" comes after Resolved and does not carry the resolved flag. The
     * incident is resolved all the same, so there is nothing to acknowledge -
     * and no Resolve, which could only move it back up the list.
     */
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE, CLOSED_STATE],
    });
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        currentIncidentState: makeNamedEntityWithColor({
          _id: CLOSED_STATE._id,
          name: CLOSED_STATE.name,
        }),
      }),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(
      screen.queryByRole("button", { name: "Acknowledge incident" }),
    ).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Resolve incident" }),
    ).toBeNull();
    expect(screen.queryByText("Actions")).toBeNull();
    expect(screen.getByText("Response complete")).toBeTruthy();
  });

  test("a project with no acknowledged state offers only the state it does have", async () => {
    /*
     * Incident states are configured per project, and a project can perfectly
     * well have no acknowledged state at all. Offering an Acknowledge button
     * there would post a state id that does not exist.
     */
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, RESOLVED_STATE],
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(
      screen.queryByRole("button", { name: "Acknowledge incident" }),
    ).toBeNull();
    expect(
      screen.getByRole("button", { name: "Resolve incident" }),
    ).toBeTruthy();
  });

  test("states that never arrived offer no controls at all, and the incident is still readable", async () => {
    mockIncidentStates.current = queryState<IncidentState[]>({
      isError: true,
      error: new Error("Request failed with status code 500"),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("Checkout is down")).toBeTruthy();
    expect(
      screen.queryByRole("button", { name: "Acknowledge incident" }),
    ).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Resolve incident" }),
    ).toBeNull();
  });
});

describe("Acknowledging and resolving", () => {
  let alertSpy: jest.SpyInstance;
  let incidentFixture: IncidentItem;
  let refetchIncident: jest.Mock;
  let refetchTimeline: jest.Mock;
  let refetchFeed: jest.Mock;

  beforeEach(() => {
    alertSpy = jest.spyOn(Alert, "alert").mockImplementation(() => {
      return undefined;
    });
    incidentFixture = makeLoadedIncident();
    refetchIncident = jest.fn(async () => {
      return undefined;
    });
    refetchTimeline = jest.fn(async () => {
      return undefined;
    });
    refetchFeed = jest.fn(async () => {
      return undefined;
    });

    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: incidentFixture,
      refetch: refetchIncident as unknown as IncidentDetailState["refetch"],
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>({
      refetch: refetchTimeline as unknown as IncidentTimelineState["refetch"],
    });
    mockIncidentFeed.current = queryState<FeedItem[]>({
      data: [],
      refetch: refetchFeed as unknown as IncidentFeedState["refetch"],
    });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
    changeIncidentStateMock.mockResolvedValue(undefined);
  });

  afterEach(() => {
    alertSpy.mockRestore();
  });

  test("the state that was pressed is the state that is sent", async () => {
    const client: QueryClient = createSeedableClient();
    client.setQueryData(INCIDENT_QUERY_KEY, incidentFixture);

    await renderScreen(client);

    await fireEvent.press(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    );

    await waitFor(() => {
      expect(changeIncidentStateMock).toHaveBeenCalledWith(
        PROJECT_ID,
        INCIDENT_ID,
        ACKNOWLEDGED_STATE._id,
      );
    });
  });

  test("Resolve sends the project's resolved state - the first flagged from the top - whatever order the states arrive in", async () => {
    /*
     * A project may flag a second state resolved further down. Resolve means
     * the first one from the top (utils/resolvedState), so a list that
     * arrives with the lower one first still resolves into Resolved.
     */
    const autoClosedState: IncidentState = makeIncidentState({
      _id: "incident-state-auto-closed",
      name: "Auto-closed",
      isCreatedState: false,
      isResolvedState: true,
      order: 5,
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [autoClosedState, TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    const client: QueryClient = createSeedableClient();
    client.setQueryData(INCIDENT_QUERY_KEY, incidentFixture);

    await renderScreen(client);

    await fireEvent.press(
      screen.getByRole("button", { name: "Resolve incident" }),
    );

    await waitFor(() => {
      expect(changeIncidentStateMock).toHaveBeenCalledWith(
        PROJECT_ID,
        INCIDENT_ID,
        RESOLVED_STATE._id,
      );
    });
  });

  test("the new state is in the cache before the request comes back", async () => {
    /*
     * The optimistic write is the reason the chip flips the instant a thumb
     * lands rather than a second later, and it is a hand-written key that
     * nothing type-checks against the hook. If it drifts, the write lands in
     * an entry nobody reads: the responder acknowledges the page and the
     * screen keeps saying Triage, with nothing thrown anywhere.
     */
    const inFlight: Deferred = deferRequest();
    changeIncidentStateMock.mockReturnValue(inFlight.promise);
    const client: QueryClient = createSeedableClient();
    client.setQueryData(INCIDENT_QUERY_KEY, incidentFixture);

    await renderScreen(client);

    /*
     * Not awaited, and that is the point: awaiting the press would wait on the
     * request handler itself, which this test is deliberately holding open.
     */
    fireEvent.press(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    );

    await waitFor(() => {
      expect(changeIncidentStateMock).toHaveBeenCalled();
    });

    const optimistic: IncidentItem | undefined =
      client.getQueryData<IncidentItem>(INCIDENT_QUERY_KEY);
    expect(optimistic?.currentIncidentState.name).toBe("Acknowledged");
    expect(optimistic?.title).toBe("Checkout is down");

    inFlight.settle();

    await waitFor(() => {
      expect(refetchIncident).toHaveBeenCalled();
    });
  });

  test("a change that lands refreshes everything the change rewrote", async () => {
    const client: QueryClient = createSeedableClient();
    client.setQueryData(INCIDENT_QUERY_KEY, incidentFixture);

    await renderScreen(client);

    await fireEvent.press(
      screen.getByRole("button", { name: "Resolve incident" }),
    );

    await waitFor(() => {
      expect(refetchIncident).toHaveBeenCalled();
    });
    expect(refetchTimeline).toHaveBeenCalled();
    expect(refetchFeed).toHaveBeenCalled();
  });

  test("the incidents list is invalidated too, so it cannot go on showing the old state", async () => {
    /*
     * The responder came here from the list and will go straight back to it. A
     * list still showing "Triage" for an incident that was just resolved is
     * how an incident gets worked twice.
     */
    const client: QueryClient = createSeedableClient();
    client.setQueryData(INCIDENT_QUERY_KEY, incidentFixture);
    client.setQueryData(["incidents"], [incidentFixture]);

    await renderScreen(client);

    await fireEvent.press(
      screen.getByRole("button", { name: "Resolve incident" }),
    );

    await waitFor(() => {
      expect(client.getQueryState(["incidents"])?.isInvalidated).toBe(true);
    });
  });

  test("a change that fails puts the old state back and says so", async () => {
    /*
     * Without the rollback the screen would keep claiming the incident was
     * acknowledged when the server never heard about it - the worst possible
     * outcome here, because the responder stops watching.
     */
    changeIncidentStateMock.mockRejectedValue(
      new Error("Request failed with status code 500"),
    );
    const client: QueryClient = createSeedableClient();
    client.setQueryData(INCIDENT_QUERY_KEY, incidentFixture);

    await renderScreen(client);

    await fireEvent.press(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    );

    await waitFor(() => {
      expect(alertSpy).toHaveBeenCalledWith(
        "Could not change the state to Acknowledged",
        "Request failed with status code 500",
      );
    });
    expect(client.getQueryData<IncidentItem>(INCIDENT_QUERY_KEY)).toEqual(
      incidentFixture,
    );
  });

  test("a second press while the first change is in flight sends nothing", async () => {
    /*
     * A press that looks like it did nothing gets pressed again. Both writes
     * would post to the state timeline, which is an audit log, so the incident
     * would carry two acknowledgements a second apart from one thumb.
     */
    const inFlight: Deferred = deferRequest();
    changeIncidentStateMock.mockReturnValue(inFlight.promise);
    const client: QueryClient = createSeedableClient();
    client.setQueryData(INCIDENT_QUERY_KEY, incidentFixture);

    await renderScreen(client);

    fireEvent.press(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    );

    /*
     * Waiting here is what lets the disabled state reach the button; a press
     * that is not blocked would call the api synchronously, so the count below
     * is settled by the time it is read either way.
     */
    await waitFor(() => {
      expect(changeIncidentStateMock).toHaveBeenCalledTimes(1);
    });

    fireEvent.press(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    );

    expect(changeIncidentStateMock).toHaveBeenCalledTimes(1);

    inFlight.settle();

    await waitFor(() => {
      expect(refetchIncident).toHaveBeenCalled();
    });
  });
});

describe("Adding a note", () => {
  const NOTE_PLACEHOLDER: string = "Write a note...";
  let alertSpy: jest.SpyInstance;
  let refetchNotes: jest.Mock;

  beforeEach(() => {
    alertSpy = jest.spyOn(Alert, "alert").mockImplementation(() => {
      return undefined;
    });
    refetchNotes = jest.fn(async () => {
      return undefined;
    });

    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident(),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({
      data: [],
      refetch: refetchNotes as unknown as IncidentNotesState["refetch"],
    });
    createIncidentNoteMock.mockResolvedValue(undefined);
  });

  afterEach(() => {
    alertSpy.mockRestore();
  });

  test("an incident with no notes says so rather than showing an empty space", async () => {
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("No notes yet.")).toBeTruthy();
  });

  test("the notes that exist are listed with who wrote them", async () => {
    mockIncidentNotes.current = queryState<NoteItem[]>({
      data: [
        makeNote({ note: "Rolled back the payments deploy." }),
        makeNote({
          _id: "note-2",
          note: "Checkout is answering again.",
          createdByUser: { _id: "user-2", name: "Grace Hopper" },
        }),
      ],
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("Rolled back the payments deploy.")).toBeTruthy();
    expect(screen.getByText("Ada Lovelace")).toBeTruthy();
    expect(screen.getByText("Checkout is answering again.")).toBeTruthy();
    expect(screen.getByText("Grace Hopper")).toBeTruthy();
    expect(screen.queryByText("No notes yet.")).toBeNull();
  });

  test("a note that posts is filed, the list is refreshed and the sheet closes", async () => {
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    await fireEvent.press(screen.getByText("Add Note"));

    await fireEvent.changeText(
      screen.getByPlaceholderText(NOTE_PLACEHOLDER),
      "Rolled back the payments deploy.",
    );
    await fireEvent.press(screen.getByRole("button", { name: "Submit" }));

    await waitFor(() => {
      expect(createIncidentNoteMock).toHaveBeenCalledWith(
        PROJECT_ID,
        INCIDENT_ID,
        "Rolled back the payments deploy.",
      );
    });
    expect(refetchNotes).toHaveBeenCalled();
    await waitFor(() => {
      expect(screen.queryByPlaceholderText(NOTE_PLACEHOLDER)).toBeNull();
    });
  });

  test("a note that fails to post keeps the sheet open with the words still in it", async () => {
    /*
     * A note is often the only written record of what somebody did in the
     * middle of the night, typed with one thumb. Closing the sheet on a failed
     * POST would throw it away with nothing to retry from.
     */
    createIncidentNoteMock.mockRejectedValue(
      new Error("Network request failed"),
    );
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    await fireEvent.press(screen.getByText("Add Note"));
    await fireEvent.changeText(
      screen.getByPlaceholderText(NOTE_PLACEHOLDER),
      "Rolled back the payments deploy.",
    );
    await fireEvent.press(screen.getByRole("button", { name: "Submit" }));

    await waitFor(() => {
      expect(alertSpy).toHaveBeenCalledWith(
        "Could not add the note",
        "Network request failed",
      );
    });
    expect(screen.getByPlaceholderText(NOTE_PLACEHOLDER).props.value).toBe(
      "Rolled back the payments deploy.",
    );
    expect(refetchNotes).not.toHaveBeenCalled();
  });
});

describe("The postmortem", () => {
  beforeEach(() => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({ title: "Checkout outage" }),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
  });

  afterEach(() => {
    mockPostmortem.current = { data: undefined };
    mockPostmortemActionItems.current = { data: undefined };
    jest.restoreAllMocks();
  });

  test("an incident without one has no postmortem section", async () => {
    mockPostmortem.current = {
      data: { note: "", status: null, postedAt: null, showOnStatusPage: false },
    };
    mockPostmortemActionItems.current = { data: [] };

    await renderScreen(createTestQueryClient());

    expect(screen.getByText("Checkout outage")).toBeTruthy();
    expect(screen.queryByTestId("postmortem-section")).toBeNull();
  });

  test("a written one follows the remediation notes and opens on the web", async () => {
    const openUrlSpy: jest.SpyInstance = jest
      .spyOn(Linking, "openURL")
      .mockResolvedValue(true);
    mockPostmortem.current = {
      data: {
        note: "The connection pool was exhausted.",
        status: {
          _id: "status-done",
          name: "Completed",
          isCompletedStatus: true,
        },
        postedAt: null,
        showOnStatusPage: false,
      },
    };
    mockPostmortemActionItems.current = {
      data: [
        {
          _id: "item-1",
          title: "Alert on pool saturation",
          status: "Open",
          priority: "High",
          ownerUser: null,
          dueDate: null,
          link: "https://acme.atlassian.net/browse/OPS-1234",
          closedAt: null,
        },
      ],
    };

    await renderScreen(createTestQueryClient());

    const headings: Array<string> = screen
      .getAllByRole("header")
      .map((heading: ReturnType<typeof screen.getByText>) => {
        return String(heading.props.children);
      });
    expect(headings.indexOf("Postmortem")).toBe(
      headings.indexOf("Remediation Notes") + 1,
    );
    expect(screen.getByText("The connection pool was exhausted.")).toBeTruthy();
    expect(screen.getByText("Alert on pool saturation")).toBeTruthy();
    expect(
      screen.getByRole("link", { name: "acme.atlassian.net/browse/OPS-1234" }),
    ).toBeTruthy();

    await fireEvent.press(
      screen.getByRole("button", { name: "Open in Browser" }),
    );
    await waitFor(() => {
      expect(openUrlSpy).toHaveBeenCalledWith(
        `https://oneuptime.com/dashboard/${PROJECT_ID}/incidents/${INCIDENT_ID}/postmortem`,
      );
    });
  });
});

describe("The activity feed", () => {
  beforeEach(() => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident(),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
  });

  test("what happened to the incident is listed under its own heading", async () => {
    mockIncidentFeed.current = queryState<FeedItem[]>({
      data: [
        makeFeedItem({
          _id: "feed-1",
          feedInfoInMarkdown: "Incident declared by Ada Lovelace",
        }),
        makeFeedItem({
          _id: "feed-2",
          feedInfoInMarkdown: "The payments team was paged",
        }),
      ],
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("Activity Feed")).toBeTruthy();
    expect(screen.getByText("Incident declared by Ada Lovelace")).toBeTruthy();
    expect(screen.getByText("The payments team was paged")).toBeTruthy();
  });

  test("an incident with nothing in its feed leaves the heading off", async () => {
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.queryByText("Activity Feed")).toBeNull();
  });

  test("a feed that failed to load leaves the heading off too, and the incident stays readable", async () => {
    mockIncidentFeed.current = queryState<FeedItem[]>({
      isError: true,
      error: new Error("Request failed with status code 401"),
    });
    const client: QueryClient = createTestQueryClient();

    await renderScreen(client);

    expect(screen.getByText("Checkout is down")).toBeTruthy();
    expect(screen.queryByText("Activity Feed")).toBeNull();
  });
});

describe("Readable response controls and bottom reachability", () => {
  beforeEach(() => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({ description: "Context for the responder" }),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
  });

  test("response actions are placed before context so they are immediately discoverable", async () => {
    await renderScreen(createTestQueryClient());
    const contentOrder: string[] = screen
      .getAllByText(/^(Acknowledge|Description)$/)
      .map((element: ReturnType<typeof screen.getByText>) => {
        return String(element.props.children);
      });
    expect(contentOrder).toEqual(["Acknowledge", "Description"]);
    expect(screen.queryByText("Actions")).toBeNull();
    expect(
      screen.getByText(
        "Acknowledge to let your team know you are responding. Resolve once recovery is confirmed.",
      ),
    ).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    ).toBeTruthy();
  });

  test("resolved incidents explain the next step and retain reachable team notes", async () => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        currentIncidentState: makeNamedEntityWithColor({
          _id: RESOLVED_STATE._id,
          name: RESOLVED_STATE.name,
        }),
      }),
    });
    await renderScreen(createTestQueryClient());
    expect(
      screen.getByText(
        "This incident is resolved. Review the context and team notes below.",
      ),
    ).toBeTruthy();
    expect(
      screen.queryByRole("button", { name: "Resolve incident" }),
    ).toBeNull();
    expect(
      screen.getByTestId("detail-scroll").props.contentContainerStyle
        .paddingBottom,
    ).toBe(248);
  });
});

describe("Guidance and actions for each response stage", () => {
  beforeEach(() => {
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function loadInState(state: IncidentState): void {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        currentIncidentState: makeNamedEntityWithColor({
          _id: state._id,
          name: state.name,
        }),
      }),
    });
  }

  test("an unacknowledged incident asks for a responder, with Acknowledge as the primary action", async () => {
    loadInState(TRIAGE_STATE);
    await renderScreen(createTestQueryClient());

    const guidance: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("response-guidance");
    expect(within(guidance).getByText("Needs a responder")).toBeTruthy();
    expect(
      within(guidance).getByRole("button", { name: "Acknowledge incident" }),
    ).toHaveStyle({ backgroundColor: lightColors.actionPrimary });
    expect(
      within(guidance).getByRole("button", { name: "Resolve incident" }),
    ).toHaveStyle({ backgroundColor: lightColors.backgroundElevated });
  });

  test("an acknowledged incident is in progress, and Resolve becomes the primary action", async () => {
    loadInState(ACKNOWLEDGED_STATE);
    await renderScreen(createTestQueryClient());

    const guidance: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("response-guidance");
    expect(within(guidance).getByText("Response in progress")).toBeTruthy();
    expect(
      within(guidance).getByText(
        "A responder has acknowledged this incident. Resolve it once recovery is confirmed.",
      ),
    ).toBeTruthy();
    expect(
      within(guidance).getByRole("button", { name: "Resolve incident" }),
    ).toHaveStyle({ backgroundColor: lightColors.actionPrimary });
    expect(
      within(guidance).queryByRole("button", { name: "Acknowledge incident" }),
    ).toBeNull();
  });

  test("a resolved incident says the response is complete and offers no buttons", async () => {
    loadInState(RESOLVED_STATE);
    await renderScreen(createTestQueryClient());

    const guidance: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("response-guidance");
    expect(within(guidance).getByText("Response complete")).toBeTruthy();
    expect(within(guidance).queryAllByRole("button")).toHaveLength(0);
    // The state pill names the state once; the guidance does not repeat it.
    expect(screen.getAllByText("Resolved")).toHaveLength(1);
  });

  test("the header names the severity and says how long ago it was declared", async () => {
    jest
      .spyOn(Date, "now")
      .mockReturnValue(Date.parse("2026-09-14T12:00:00.000Z"));
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        declaredAt: "2026-09-14T09:00:00.000Z",
      }),
    });
    await renderScreen(createTestQueryClient());

    expect(screen.getByText("Declared 3h ago")).toBeTruthy();
    expect(screen.getByTestId("detail-state-pill")).toBeTruthy();
  });

  test("the loading placeholder is the detail-shaped skeleton, inside the page gutters", async () => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      isLoading: true,
    });
    await renderScreen(createTestQueryClient());

    expect(screen.getByTestId("response-detail-skeleton")).toBeTruthy();
    expect(screen.getByRole("progressbar")).toBeTruthy();
  });
});

describe("The incident in dark mode", () => {
  beforeEach(() => {
    mockSystemScheme = "dark";
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({ description: "## Impact\n\nCheckout fails." }),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({
      data: [makeFeedItem({ feedInfoInMarkdown: "Incident declared" })],
    });
    mockIncidentNotes.current = queryState<NoteItem[]>({
      data: [makeNote({ note: "Rolled back the payments deploy." })],
    });
  });

  afterEach(() => {
    mockSystemScheme = "light";
  });

  test("the canvas, cards, guidance and notes all use the dark palette", async () => {
    await render(
      <ThemeProvider>
        <IncidentDetailScreen route={route} navigation={navigation} />
      </ThemeProvider>,
      { wrapper: createQueryWrapper(createTestQueryClient()) },
    );

    expect(screen.getByTestId("detail-scroll")).toHaveStyle({
      backgroundColor: darkColors.backgroundPrimary,
    });
    expect(
      screen.getByRole("header", { name: "Checkout is down" }),
    ).toHaveStyle({ color: darkColors.textPrimary });
    expect(screen.getByTestId("response-guidance")).toHaveStyle({
      backgroundColor: darkColors.backgroundElevated,
    });
    expect(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    ).toHaveStyle({ backgroundColor: darkColors.actionPrimary });
    for (const card of screen.getAllByTestId("response-section-card")) {
      expect(card).toHaveStyle({
        backgroundColor: darkColors.backgroundElevated,
        borderColor: darkColors.borderSubtle,
        borderRadius: radius.lg,
      });
    }
    expect(screen.getByText("Impact")).toHaveStyle({
      color: darkColors.textPrimary,
    });
    expect(screen.getByTestId("note-card")).toHaveStyle({
      backgroundColor: darkColors.backgroundElevated,
    });
    expect(screen.getByTestId("feed-entry-time")).toHaveStyle({
      color: darkColors.textTertiary,
    });
  });
});

describe("Acknowledged by the order of the project's states (utils/acknowledgedState)", () => {
  /*
   * A state the project placed between Acknowledged and Resolved -
   * "Investigating", "Mitigated" - without the acknowledged flag. An incident
   * in it has been acknowledged: on-call stopped paging when it got there, and
   * the server refuses a move back up the list. The screen used to offer
   * Acknowledge here because the current state was not the acknowledged state
   * itself, and pressing it could only fail.
   */
  const INVESTIGATING_STATE: IncidentState = makeIncidentState({
    _id: "incident-state-investigating",
    name: "Investigating",
    isCreatedState: false,
    order: 3,
  });
  const LATER_RESOLVED_STATE: IncidentState = makeIncidentState({
    _id: "incident-state-resolved",
    name: "Resolved",
    isCreatedState: false,
    isResolvedState: true,
    order: 4,
  });
  const SECOND_ACKNOWLEDGED_STATE: IncidentState = makeIncidentState({
    _id: "incident-state-second-acknowledged",
    name: "Escalated",
    isCreatedState: false,
    isAcknowledgedState: true,
    order: 3,
  });

  beforeEach(() => {
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [
        TRIAGE_STATE,
        ACKNOWLEDGED_STATE,
        INVESTIGATING_STATE,
        LATER_RESOLVED_STATE,
      ],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
    changeIncidentStateMock.mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function loadInState(state: IncidentState): void {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        currentIncidentState: makeNamedEntityWithColor({
          _id: state._id,
          name: state.name,
        }),
      }),
    });
  }

  test("an incident in a state after Acknowledged is not offered Acknowledge, only Resolve", async () => {
    loadInState(INVESTIGATING_STATE);
    await renderScreen(createTestQueryClient());

    const guidance: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("response-guidance");
    expect(
      within(guidance).queryByRole("button", { name: "Acknowledge incident" }),
    ).toBeNull();
    expect(
      within(guidance).getByRole("button", { name: "Resolve incident" }),
    ).toHaveStyle({ backgroundColor: lightColors.actionPrimary });
  });

  test("it reads as a response in progress, as an acknowledged incident does", async () => {
    loadInState(INVESTIGATING_STATE);
    await renderScreen(createTestQueryClient());

    const guidance: ReturnType<typeof screen.getByTestId> =
      screen.getByTestId("response-guidance");
    expect(within(guidance).getByText("Response in progress")).toBeTruthy();
    expect(
      within(guidance).getByText(
        "A responder has acknowledged this incident. Resolve it once recovery is confirmed.",
      ),
    ).toBeTruthy();
  });

  test("a state before Acknowledged still asks for one", async () => {
    loadInState(TRIAGE_STATE);
    await renderScreen(createTestQueryClient());

    expect(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    ).toBeTruthy();
    expect(screen.getByText("Needs a responder")).toBeTruthy();
  });

  test("a second state flagged acknowledged further down counts as acknowledged too", async () => {
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [
        TRIAGE_STATE,
        ACKNOWLEDGED_STATE,
        SECOND_ACKNOWLEDGED_STATE,
        LATER_RESOLVED_STATE,
      ],
    });
    loadInState(SECOND_ACKNOWLEDGED_STATE);
    await renderScreen(createTestQueryClient());

    expect(
      screen.queryByRole("button", { name: "Acknowledge incident" }),
    ).toBeNull();
    expect(
      screen.getByRole("button", { name: "Resolve incident" }),
    ).toBeTruthy();
  });

  test("Acknowledge sends the project's acknowledged state - the first flagged from the top - whatever order the states arrive in", async () => {
    /*
     * A list that arrives with a lower flagged state first must still move
     * the incident into Acknowledged: the state the server's own Acknowledge
     * moves it into.
     */
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [
        SECOND_ACKNOWLEDGED_STATE,
        LATER_RESOLVED_STATE,
        TRIAGE_STATE,
        ACKNOWLEDGED_STATE,
      ],
    });
    loadInState(TRIAGE_STATE);
    const client: QueryClient = createSeedableClient();
    client.setQueryData(
      INCIDENT_QUERY_KEY,
      mockIncidentDetail.current.data as IncidentItem,
    );

    await renderScreen(client);

    await fireEvent.press(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    );

    await waitFor(() => {
      expect(changeIncidentStateMock).toHaveBeenCalledWith(
        PROJECT_ID,
        INCIDENT_ID,
        ACKNOWLEDGED_STATE._id,
      );
    });
  });
});

describe("Escalating the page", () => {
  /*
   * The person an on-call policy is paging about the incident, who cannot
   * take it, escalates it from here: the policy pages its next level now
   * instead of waiting. Only they are offered it, and only while the
   * incident still waits for somebody to take it.
   */
  let alertSpy: jest.SpyInstance;
  let refetchTimeline: jest.Mock;
  let refetchFeed: jest.Mock;

  const fetchPassOnMock: jest.Mock =
    passOnApi.fetchOnCallPassOnPages as unknown as jest.Mock;
  const passOnMock: jest.Mock =
    passOnApi.passOnOnCallPages as unknown as jest.Mock;

  const PASS_ON_PAGE: OnCallPassOnPage = {
    executionLogId: "run-1",
    policyName: "Payments",
    sentence:
      "This will immediately page Platform leads (Level 2 of 3), without waiting.",
  };

  function lastAlert(): [
    string,
    string | undefined,
    Array<{ text?: string; onPress?: () => void }> | undefined,
  ] {
    const calls: Array<Array<unknown>> = alertSpy.mock.calls;
    return calls[calls.length - 1] as [
      string,
      string | undefined,
      Array<{ text?: string; onPress?: () => void }> | undefined,
    ];
  }

  beforeEach(() => {
    alertSpy = jest.spyOn(Alert, "alert").mockImplementation(() => {
      return undefined;
    });
    refetchTimeline = jest.fn(async () => {
      return undefined;
    });
    refetchFeed = jest.fn(async () => {
      return undefined;
    });
    fetchPassOnMock.mockClear();
    passOnMock.mockClear();

    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident(),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>({
      refetch: refetchTimeline as unknown as IncidentTimelineState["refetch"],
    });
    mockIncidentFeed.current = queryState<FeedItem[]>({
      data: [],
      refetch: refetchFeed as unknown as IncidentFeedState["refetch"],
    });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
  });

  afterEach(() => {
    alertSpy.mockRestore();
    mockPassOnPages.current = null;
  });

  test("somebody the policy is not paging is offered no Escalate", async () => {
    mockPassOnPages.current = [];

    await renderScreen(createTestQueryClient());

    await waitFor(() => {
      return expect(fetchPassOnMock).toHaveBeenCalledWith(
        PROJECT_ID,
        "incident",
        INCIDENT_ID,
      );
    });
    expect(
      screen.queryByRole("button", { name: "Escalate this incident" }),
    ).toBeNull();
    expect(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    ).toBeTruthy();
  });

  test("the person being paged is offered it, after Acknowledge and Resolve", async () => {
    mockPassOnPages.current = [PASS_ON_PAGE];

    await renderScreen(createTestQueryClient());

    const passOn: unknown = await screen.findByRole("button", {
      name: "Escalate this incident",
    });
    const buttons: Array<unknown> = within(
      screen.getByTestId("response-actions"),
    ).getAllByRole("button");

    expect(buttons).toHaveLength(3);
    expect(buttons[2]).toBe(passOn);
    expect(screen.getByText("Escalate")).toBeTruthy();
    expect(screen.queryByText("Pass it on")).toBeNull();
  });

  test("an incident somebody acknowledged is not offered it, whatever the server last said", async () => {
    mockPassOnPages.current = [PASS_ON_PAGE];
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        currentIncidentState: makeNamedEntityWithColor({
          _id: ACKNOWLEDGED_STATE._id,
          name: ACKNOWLEDGED_STATE.name,
        }),
      }),
    });

    await renderScreen(createTestQueryClient());

    await waitFor(() => {
      return expect(fetchPassOnMock).toHaveBeenCalled();
    });
    expect(
      screen.queryByRole("button", { name: "Escalate this incident" }),
    ).toBeNull();
  });

  test("it asks first, in the maintainer's words, escalates it, says what it did, and reads the feed and timeline again", async () => {
    mockPassOnPages.current = [PASS_ON_PAGE];
    passOnMock.mockResolvedValueOnce([
      {
        passedOn: true,
        policyName: "Payments",
        sentence:
          "The policy is now paging Platform leads (Level 2 of 3): Sam Lee.",
      },
    ]);

    await renderScreen(createTestQueryClient());

    // Awaited: a press is an act() of its own, and one left open stops every render after it.
    await fireEvent.press(
      await screen.findByRole("button", { name: "Escalate this incident" }),
    );

    const [title, message, choices] = lastAlert();

    expect(title).toBe("Escalate Incident?");
    expect(message).toBe(
      `${PASS_ON_PAGE.sentence}\n\nThis policy will not page you again for this incident.`,
    );
    // Nothing is escalated until they say so.
    expect(passOnMock).not.toHaveBeenCalled();

    // Read again after escalating: no longer paged.
    mockPassOnPages.current = [];

    await act(async () => {
      choices!.find((choice: { text?: string }) => {
        return choice.text === "Escalate";
      })!.onPress!();
    });

    await waitFor(() => {
      return expect(lastAlert()[0]).toBe("Incident escalated");
    });
    expect(lastAlert()[1]).toBe(
      "The policy is now paging Platform leads (Level 2 of 3): Sam Lee.\n\nThis policy will not page you again for this incident.",
    );
    expect(passOnMock).toHaveBeenCalledWith(
      PROJECT_ID,
      "incident",
      INCIDENT_ID,
    );

    await waitFor(() => {
      return expect(refetchFeed).toHaveBeenCalled();
    });
    expect(refetchTimeline).toHaveBeenCalled();
    await waitFor(() => {
      return expect(
        screen.queryByRole("button", { name: "Escalate this incident" }),
      ).toBeNull();
    });
  });
});
describe("Paged again, and answering a page from its push", () => {
  /*
   * A page again: the policy's acknowledgement timeout ran out with the
   * incident still acknowledged and not resolved, and it pages the reader
   * again. The incident's own Acknowledge is gone - it is acknowledged - so
   * the reader gets Acknowledge again first, then Resolve and Escalate.
   *
   * And Acknowledge or Escalate tapped under the page's push: the incident
   * opens with the action in its params, and the screen does it once it
   * knows the incident, its states and the reader's pages - then takes it
   * out of its params.
   */
  let alertSpy: jest.SpyInstance;
  let setParams: jest.Mock;

  const fetchPassOnMock: jest.Mock =
    passOnApi.fetchOnCallPassOnPages as unknown as jest.Mock;
  const acknowledgeAgainMock: jest.Mock =
    passOnApi.acknowledgeOnCallPagesAgain as unknown as jest.Mock;

  const PAGE: OnCallPassOnPage = {
    executionLogId: "run-1",
    policyName: "Payments",
    sentence:
      "This will immediately page Platform leads (Level 2 of 3), without waiting.",
  };
  const PAGE_AGAIN: OnCallPassOnPage = { ...PAGE, isPageAgain: true };

  function acknowledgedIncident(): IncidentItem {
    return makeLoadedIncident({
      currentIncidentState: makeNamedEntityWithColor({
        _id: ACKNOWLEDGED_STATE._id,
        name: ACKNOWLEDGED_STATE.name,
      }),
    });
  }

  function renderWithPush(
    pushAction: unknown,
    client: QueryClient = createTestQueryClient(),
  ): ReturnType<typeof render> {
    const pushRoute: IncidentDetailProps["route"] = {
      ...route,
      params: {
        incidentId: INCIDENT_ID,
        projectId: PROJECT_ID,
        pushAction,
      },
    } as IncidentDetailProps["route"];
    const pushNavigation: IncidentDetailProps["navigation"] = {
      setParams,
    } as unknown as IncidentDetailProps["navigation"];

    return render(
      <IncidentDetailScreen route={pushRoute} navigation={pushNavigation} />,
      { wrapper: createQueryWrapper(client) },
    );
  }

  function buttonLabels(): Array<string> {
    return within(screen.getByTestId("response-actions"))
      .getAllByRole("button")
      .map((button: { props: { accessibilityLabel?: string } }) => {
        return button.props.accessibilityLabel ?? "";
      });
  }

  beforeEach(() => {
    alertSpy = jest.spyOn(Alert, "alert").mockImplementation(() => {
      return undefined;
    });
    setParams = jest.fn();
    fetchPassOnMock.mockClear();
    acknowledgeAgainMock.mockClear();
    changeIncidentStateMock.mockReset();
    changeIncidentStateMock.mockResolvedValue(undefined);

    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident(),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
  });

  afterEach(() => {
    alertSpy.mockRestore();
    mockPassOnPages.current = null;
  });

  test("paged again about an acknowledged incident: Acknowledge again, then Resolve, then Escalate", async () => {
    mockPassOnPages.current = [PAGE_AGAIN];
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: acknowledgedIncident(),
    });

    await renderScreen(createTestQueryClient());

    await screen.findByRole("button", {
      name: "Acknowledge this incident again",
    });
    expect(buttonLabels()).toEqual([
      "Acknowledge this incident again",
      "Resolve incident",
      "Escalate this incident",
    ]);
    expect(screen.getByText("Acknowledge again")).toBeTruthy();
    /*
     * Wide enough that the two words never break: a row of its own on a
     * phone, with Resolve and Escalate side by side under it.
     */
    expect(
      screen.getByRole("button", { name: "Acknowledge this incident again" }),
    ).toHaveStyle({ minWidth: PAGE_AGAIN_ACTION_MIN_WIDTH });
    for (const name of ["Resolve incident", "Escalate this incident"]) {
      expect(screen.getByRole("button", { name })).toHaveStyle({
        minWidth: RESPONSE_ACTION_MIN_WIDTH,
      });
    }
    // The record's own Acknowledge stays gone: it would move it back up the list.
    expect(
      screen.queryByRole("button", { name: "Acknowledge incident" }),
    ).toBeNull();
    expect(screen.getByText("You're being paged again")).toBeTruthy();
    expect(
      screen.getByText(
        "This incident is still not resolved. Acknowledge again if you're still on it, or escalate it.",
      ),
    ).toBeTruthy();
  });

  /*
   * Somebody asked for the reader by hand - a page sent from a chat, or a
   * policy started by hand - about an incident somebody else acknowledged
   * (#7596): the same buttons as a page again, but the reader never took
   * it, so they are paged to help, not paged again.
   */
  test("paged to help with an incident somebody else acknowledged: the same buttons, and paged - not paged again", async () => {
    mockPassOnPages.current = [{ ...PAGE_AGAIN, isAskedFor: true }];
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: acknowledgedIncident(),
    });

    await renderScreen(createTestQueryClient());

    await screen.findByRole("button", {
      name: "Acknowledge this incident again",
    });
    expect(buttonLabels()).toEqual([
      "Acknowledge this incident again",
      "Resolve incident",
      "Escalate this incident",
    ]);
    expect(screen.getByText("You're being paged")).toBeTruthy();
    expect(screen.queryByText("You're being paged again")).toBeNull();
    expect(
      screen.getByText(
        "A responder has acknowledged this incident, and you're being paged to help. Acknowledge again to answer your page, or escalate it.",
      ),
    ).toBeTruthy();
    expect(screen.queryByText(/still on it/)).toBeNull();
  });

  test("Acknowledge again answers the page, and the screen goes back to the response in progress", async () => {
    mockPassOnPages.current = [PAGE_AGAIN];
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: acknowledgedIncident(),
    });

    await renderScreen(createTestQueryClient());

    const again: unknown = await screen.findByRole("button", {
      name: "Acknowledge this incident again",
    });
    mockPassOnPages.current = [];
    await fireEvent.press(again as Parameters<typeof fireEvent.press>[0]);

    expect(acknowledgeAgainMock).toHaveBeenCalledWith(
      PROJECT_ID,
      "incident",
      INCIDENT_ID,
    );
    // No state change: the incident stays acknowledged.
    expect(changeIncidentStateMock).not.toHaveBeenCalled();
    await waitFor(() => {
      return expect(
        screen.queryByRole("button", {
          name: "Acknowledge this incident again",
        }),
      ).toBeNull();
    });
    expect(screen.getByText("Response in progress")).toBeTruthy();
    expect(buttonLabels()).toEqual(["Resolve incident"]);
    // Answered: the actions take their usual width again.
    expect(
      screen.getByRole("button", { name: "Resolve incident" }),
    ).toHaveStyle({ minWidth: RESPONSE_ACTION_MIN_WIDTH });
  });

  test("a first page on an incident nobody took: no Acknowledge again", async () => {
    mockPassOnPages.current = [PAGE];

    await renderScreen(createTestQueryClient());

    await screen.findByRole("button", { name: "Escalate this incident" });
    expect(buttonLabels()).toEqual([
      "Acknowledge incident",
      "Resolve incident",
      "Escalate this incident",
    ]);
  });

  test("the push's Acknowledge acknowledges the incident once everything is read, and leaves the params", async () => {
    mockPassOnPages.current = [PAGE];

    await renderWithPush({ kind: "acknowledge", id: "n-1:ACKNOWLEDGE_PAGE" });

    await waitFor(() => {
      return expect(changeIncidentStateMock).toHaveBeenCalledWith(
        PROJECT_ID,
        INCIDENT_ID,
        ACKNOWLEDGED_STATE._id,
      );
    });
    expect(changeIncidentStateMock).toHaveBeenCalledTimes(1);
    expect(setParams).toHaveBeenCalledWith({ pushAction: undefined });
    expect(alertSpy).not.toHaveBeenCalled();
  });

  test("the push's Acknowledge waits for the reader's pages before it decides", async () => {
    // The pages are still on their way: nothing is done yet.
    mockPassOnPages.current = null;

    await renderWithPush({ kind: "acknowledge", id: "n-2:ACKNOWLEDGE_PAGE" });

    await waitFor(() => {
      return expect(fetchPassOnMock).toHaveBeenCalled();
    });
    expect(changeIncidentStateMock).not.toHaveBeenCalled();
    expect(setParams).not.toHaveBeenCalled();
  });

  test("on a page again, the push's Acknowledge acknowledges it again - never a state change", async () => {
    mockPassOnPages.current = [PAGE_AGAIN];
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: acknowledgedIncident(),
    });

    await renderWithPush({ kind: "acknowledge", id: "n-3:ACKNOWLEDGE_PAGE" });

    await waitFor(() => {
      return expect(acknowledgeAgainMock).toHaveBeenCalledWith(
        PROJECT_ID,
        "incident",
        INCIDENT_ID,
      );
    });
    expect(changeIncidentStateMock).not.toHaveBeenCalled();
  });

  test("an incident acknowledged meanwhile: the push's Acknowledge says so, and does nothing", async () => {
    mockPassOnPages.current = [];
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: acknowledgedIncident(),
    });

    await renderWithPush({ kind: "acknowledge", id: "n-4:ACKNOWLEDGE_PAGE" });

    await waitFor(() => {
      return expect(alertSpy).toHaveBeenCalledWith(
        "Already acknowledged",
        "This incident was already acknowledged, and you are not being paged about it.",
      );
    });
    expect(changeIncidentStateMock).not.toHaveBeenCalled();
    expect(acknowledgeAgainMock).not.toHaveBeenCalled();
  });

  test("the push's Escalate asks first, exactly as the screen's Escalate does", async () => {
    mockPassOnPages.current = [PAGE];

    await renderWithPush({ kind: "escalate", id: "n-5:ESCALATE_PAGE" });

    await waitFor(() => {
      return expect(alertSpy).toHaveBeenCalledWith(
        "Escalate Incident?",
        `${PAGE.sentence}\n\nThis policy will not page you again for this incident.`,
        expect.any(Array),
      );
    });
    // Nothing is escalated until the reader says so.
    expect(passOnApi.passOnOnCallPages).not.toHaveBeenCalled();
    expect(setParams).toHaveBeenCalledWith({ pushAction: undefined });
  });

  test("the push's Escalate, with nothing to escalate any more, says so", async () => {
    mockPassOnPages.current = [];

    await renderWithPush({ kind: "escalate", id: "n-6:ESCALATE_PAGE" });

    await waitFor(() => {
      return expect(alertSpy).toHaveBeenCalledWith(
        "Nothing to escalate",
        "You are not being paged about this right now.",
      );
    });
  });

  test("a re-render never does the push's action twice", async () => {
    mockPassOnPages.current = [PAGE];
    const client: QueryClient = createTestQueryClient();

    const rendered: Awaited<ReturnType<typeof render>> = await renderWithPush(
      { kind: "escalate", id: "n-7:ESCALATE_PAGE" },
      client,
    );

    await waitFor(() => {
      return expect(alertSpy).toHaveBeenCalledTimes(1);
    });
    await rendered.rerender(
      <IncidentDetailScreen
        route={
          {
            ...route,
            params: {
              incidentId: INCIDENT_ID,
              projectId: PROJECT_ID,
              pushAction: { kind: "escalate", id: "n-7:ESCALATE_PAGE" },
            },
          } as IncidentDetailProps["route"]
        }
        navigation={
          { setParams } as unknown as IncidentDetailProps["navigation"]
        }
      />,
    );

    expect(alertSpy).toHaveBeenCalledTimes(1);
  });
});

/*
 * Paged about it only as an observer (oncall/observerPage.ts): kept informed
 * while others respond. The screen says FYI (observer), offers "I've seen
 * it" first and filled, and never offers the record's own Acknowledge for
 * the page - which would take it on, stop everybody else's page and make the
 * reader its commander. The push's "I've seen it" marks the page seen, and
 * never changes the record's state. Once seen, the screen is as for anybody.
 */
describe("Paged as an observer", () => {
  let setParams: jest.Mock;
  let observerAlertSpy: jest.SpyInstance;
  const markSeenMock: jest.Mock =
    observerApi.markOnCallObserverPagesSeen as unknown as jest.Mock;
  const fetchObserverMock: jest.Mock =
    observerApi.fetchOnCallObserverPages as unknown as jest.Mock;

  const OBSERVER_PAGE: OnCallObserverPage = {
    executionLogId: "run-observer",
    policyName: "Oversight",
  };

  async function renderObserverScreen(pushAction?: unknown): Promise<void> {
    const props: IncidentDetailProps = {
      route: {
        key: "IncidentDetail-observer",
        name: "IncidentDetail",
        params: {
          incidentId: INCIDENT_ID,
          projectId: PROJECT_ID,
          ...(pushAction ? { pushAction } : {}),
        },
      },
      navigation: { setParams },
    } as unknown as IncidentDetailProps;

    await render(<IncidentDetailScreen {...props} />, {
      wrapper: createQueryWrapper(createTestQueryClient()),
    });
  }

  function actionLabels(): Array<string> {
    return within(screen.getByTestId("response-actions"))
      .getAllByRole("button")
      .map((button: { props: { accessibilityLabel?: string } }) => {
        return button.props.accessibilityLabel ?? "";
      });
  }

  beforeEach(() => {
    setParams = jest.fn();
    observerAlertSpy = jest.spyOn(Alert, "alert").mockImplementation(() => {
      return undefined;
    });
    markSeenMock.mockClear();
    fetchObserverMock.mockClear();
    changeIncidentStateMock.mockReset();
    changeIncidentStateMock.mockResolvedValue(undefined);
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident(),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>();
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });
  });

  afterEach(() => {
    observerAlertSpy.mockRestore();
    mockObserverPages.current = [];
    mockPassOnPages.current = null;
  });

  test("on a incident nobody has taken: FYI (observer), then I've seen it and Resolve - and no Acknowledge or Escalate", async () => {
    mockObserverPages.current = [OBSERVER_PAGE];
    // The record's open pages for Escalate say this one is an observer's.
    mockPassOnPages.current = [
      {
        executionLogId: "run-observer",
        policyName: "Oversight",
        sentence: "This will page the next level of observers.",
        isObserverPage: true,
      },
    ];

    await renderObserverScreen();

    await screen.findByRole("button", { name: "I've seen this incident" });
    expect(actionLabels()).toEqual([
      "I've seen this incident",
      "Resolve incident",
    ]);
    expect(screen.getByText("I've seen it")).toBeTruthy();
    expect(
      screen.queryByRole("button", { name: "Acknowledge incident" }),
    ).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Escalate this incident" }),
    ).toBeNull();
    expect(screen.getByText("FYI (observer)")).toBeTruthy();
    expect(
      screen.getByText(
        "You're paged as an observer: the people responding stay on this incident. Saying you've seen it does not acknowledge the incident.",
      ),
    ).toBeTruthy();
    expect(fetchObserverMock).toHaveBeenCalledWith(
      PROJECT_ID,
      "incident",
      INCIDENT_ID,
    );
  });

  test("on a incident the responders acknowledged - the usual case - FYI (observer), then I've seen it and Resolve", async () => {
    mockObserverPages.current = [OBSERVER_PAGE];
    mockPassOnPages.current = [];
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        currentIncidentState: makeNamedEntityWithColor({
          _id: ACKNOWLEDGED_STATE._id,
          name: ACKNOWLEDGED_STATE.name,
        }),
      }),
    });

    await renderObserverScreen();

    await screen.findByRole("button", { name: "I've seen this incident" });
    expect(actionLabels()).toEqual([
      "I've seen this incident",
      "Resolve incident",
    ]);
    expect(screen.getByText("FYI (observer)")).toBeTruthy();
  });

  test("I've seen it marks the page seen - no state change - and then the screen is as for anybody", async () => {
    mockObserverPages.current = [OBSERVER_PAGE];
    mockPassOnPages.current = [];

    await renderObserverScreen();

    const seen: unknown = await screen.findByRole("button", {
      name: "I've seen this incident",
    });
    mockObserverPages.current = [];
    await fireEvent.press(seen as Parameters<typeof fireEvent.press>[0]);

    expect(markSeenMock).toHaveBeenCalledWith(
      PROJECT_ID,
      "incident",
      INCIDENT_ID,
    );
    expect(changeIncidentStateMock).not.toHaveBeenCalled();
    await waitFor(() => {
      return expect(
        screen.queryByRole("button", { name: "I've seen this incident" }),
      ).toBeNull();
    });
    expect(screen.queryByText("FYI (observer)")).toBeNull();
    // Stepping in is theirs to choose now, as it is anybody's.
    expect(actionLabels()).toEqual([
      "Acknowledge incident",
      "Resolve incident",
    ]);
  });

  test("the push's I've seen it marks the page seen once everything is read, and leaves the params - never acknowledging the incident", async () => {
    mockObserverPages.current = [OBSERVER_PAGE];
    mockPassOnPages.current = [];

    await renderObserverScreen({ kind: "seen", id: "n-1:MARK_PAGE_SEEN" });

    await waitFor(() => {
      return expect(markSeenMock).toHaveBeenCalledWith(
        PROJECT_ID,
        "incident",
        INCIDENT_ID,
      );
    });
    expect(markSeenMock).toHaveBeenCalledTimes(1);
    expect(changeIncidentStateMock).not.toHaveBeenCalled();
    expect(passOnApi.acknowledgeOnCallPagesAgain).not.toHaveBeenCalled();
    expect(setParams).toHaveBeenCalledWith({ pushAction: undefined });
    expect(observerAlertSpy).not.toHaveBeenCalled();
  });

  test("the push's I've seen it waits for the reader's observer pages before it decides", async () => {
    mockObserverPages.current = null;
    mockPassOnPages.current = [];

    await renderObserverScreen({ kind: "seen", id: "n-2:MARK_PAGE_SEEN" });

    await waitFor(() => {
      return expect(fetchObserverMock).toHaveBeenCalled();
    });
    expect(markSeenMock).not.toHaveBeenCalled();
    expect(setParams).not.toHaveBeenCalled();
  });

  test("the push's I've seen it on a page somebody already answered says so, and marks nothing", async () => {
    mockObserverPages.current = [];
    mockPassOnPages.current = [];

    await renderObserverScreen({ kind: "seen", id: "n-3:MARK_PAGE_SEEN" });

    await waitFor(() => {
      return expect(observerAlertSpy).toHaveBeenCalledWith(
        "Already marked as seen",
        "This page has already been marked as seen.",
      );
    });
    expect(markSeenMock).not.toHaveBeenCalled();
    expect(changeIncidentStateMock).not.toHaveBeenCalled();
  });
});

describe("Incident triage links: monitors, Open in Web, and Share", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("tapping an affected monitor opens MonitorDetail in the Monitors tab", async () => {
    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        monitors: [
          { _id: "mon-1", name: "api.example.com" },
          { _id: "mon-2", name: "checkout.example.com" },
        ],
      }),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>({
      data: [],
    });
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });

    const parentNavigate: jest.Mock = jest.fn();
    const customNav: React.ComponentProps<
      typeof IncidentDetailScreen
    >["navigation"] = {
      getParent: () => {
        return { navigate: parentNavigate };
      },
    } as unknown as React.ComponentProps<
      typeof IncidentDetailScreen
    >["navigation"];
    const client: QueryClient = createTestQueryClient();

    await render(
      <IncidentDetailScreen
        route={{
          key: "IncidentDetail-monitors",
          name: "IncidentDetail",
          params: { incidentId: INCIDENT_ID, projectId: PROJECT_ID },
        }}
        navigation={customNav}
      />,
      { wrapper: createQueryWrapper(client) },
    );

    await fireEvent.press(screen.getByTestId("monitor-link-mon-2"));

    expect(parentNavigate).toHaveBeenCalledWith("Monitors", {
      screen: "MonitorDetail",
      initial: false,
      params: {
        monitorId: "mon-2",
        projectId: PROJECT_ID,
      },
    });
  });

  test("Open in Web and Share actions use the incident dashboard URL", async () => {
    const openUrlSpy: jest.SpyInstance = jest
      .spyOn(Linking, "openURL")
      .mockResolvedValue(true);
    const shareSpy: jest.SpyInstance = jest
      .spyOn(Share, "share")
      .mockResolvedValue({ action: Share.sharedAction });

    mockIncidentDetail.current = queryState<IncidentItem | null>({
      data: makeLoadedIncident({
        title: "Checkout outage",
        incidentNumberWithPrefix: "INC-7",
      }),
    });
    mockIncidentStates.current = queryState<IncidentState[]>({
      data: [TRIAGE_STATE, ACKNOWLEDGED_STATE, RESOLVED_STATE],
    });
    mockIncidentTimeline.current = queryState<StateTimelineItem[]>({
      data: [],
    });
    mockIncidentFeed.current = queryState<FeedItem[]>({ data: [] });
    mockIncidentNotes.current = queryState<NoteItem[]>({ data: [] });

    const client: QueryClient = createTestQueryClient();
    await renderScreen(client);

    await fireEvent.press(screen.getByTestId("incident-open-web-button"));
    await waitFor(() => {
      expect(openUrlSpy).toHaveBeenCalledWith(
        `https://oneuptime.com/dashboard/${PROJECT_ID}/incidents/${INCIDENT_ID}`,
      );
    });

    await fireEvent.press(screen.getByTestId("incident-share-button"));
    await waitFor(() => {
      expect(shareSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          title: "INC-7: Checkout outage",
          url: `https://oneuptime.com/dashboard/${PROJECT_ID}/incidents/${INCIDENT_ID}`,
        }),
      );
    });
  });
});
