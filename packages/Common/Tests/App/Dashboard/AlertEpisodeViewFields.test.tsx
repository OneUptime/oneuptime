import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { Location, MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Issue #3374's twin. The Alert Episode detail page carried a byte for byte
 * copy of the crashing Incident Episode severity renderer, and
 * alertSeverityId is nullable in exactly the same way, so an Alert Episode
 * created without a severity could not be opened either. The severity row of the
 * details card threw from inside Detail's own render, so the whole route was
 * replaced by the app level "Something went wrong" boundary. The only recovery
 * was deleting the episode, which detached every member alert.
 *
 * The card names neither the severity nor the state any more: the header above
 * it does, once, and draws a missing one as none (EpisodeChangeState.test.tsx).
 * What is left here is that the page stands without either.
 *
 * Detail now also swallows a throwing field renderer as a last resort. That
 * guard must NOT be what makes these pass: every case asserts the page never
 * logged "threw and was ignored", which is how a regression at the page level
 * stays visible instead of being quietly absorbed by the framework.
 *
 * The rest pins the overview's layout and what it reads and hands its header,
 * against the same fake server.
 */

const EPISODE_ID: string = "11111111-1111-4111-8111-111111111111";
const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const ACK_STATE_ID: string = "66666666-6666-4666-8666-666666666666";
const RESOLVED_STATE_ID: string = "77777777-7777-4777-8777-777777777777";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const getCommonHeadersMock: MockFunction = getJestMockFunction();
const loggerErrorMock: MockFunction = getJestMockFunction();

// The last props the stubbed header was rendered with.
const changeStateProps: { current: Record<string, any> | null } = {
  current: null,
};

// Every set of props the stubbed header was rendered with, in order.
const changeStateHistory: Array<Record<string, any>> = [];

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the compiled
 * requires, so the mock consts above are still unassigned when the factory
 * runs. Dereferencing them lazily, at call time, is what makes this work.
 */
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<any>) => {
        return getItemMock(...args);
      },
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      getCommonHeaders: (...args: Array<any>) => {
        return getCommonHeadersMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Logger", () => {
  return {
    __esModule: true,
    Logger: {
      error: (...args: Array<any>) => {
        return loggerErrorMock(...args);
      },
      warn: () => {
        return undefined;
      },
      log: () => {
        return undefined;
      },
      info: () => {
        return undefined;
      },
    },
  };
});

/*
 * The page's two heavy children each drive their own API traffic and neither
 * renders a detail field. Stubbing them keeps this suite pointed at the
 * Episode Details card, which is where #3374 lives. The header stub records
 * its props so the layout tests can drive a state change.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AlertEpisode/ChangeState",
  () => {
    return {
      __esModule: true,
      default: (props: Record<string, any>) => {
        changeStateProps.current = props;
        changeStateHistory.push(props);
        return null;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AlertEpisode/AlertEpisodeFeed",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

import AlertEpisodeView from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/EpisodeView/Index";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeMember from "../../../Models/DatabaseModels/AlertEpisodeMember";
import AlertEpisodeStateTimeline from "../../../Models/DatabaseModels/AlertEpisodeStateTimeline";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import Route from "../../../Types/API/Route";
import Includes from "../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import Color from "../../../Types/Color";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import UserUtil from "../../../UI/Utils/User";
import ProjectUtil from "../../../UI/Utils/Project";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import AlertEpisodeOwnerTeam from "../../../Models/DatabaseModels/AlertEpisodeOwnerTeam";
import AlertEpisodeOwnerUser from "../../../Models/DatabaseModels/AlertEpisodeOwnerUser";
import Team from "../../../Models/DatabaseModels/Team";
import { EventStatusFact } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

/*
 * Reads the page makes that these tests leave unanswered: refused at
 * once, as the network refused them, and taken as reads it could not
 * make (Tests/Helpers/RealNetworkRequests.ts).
 */
refuseRequestsTo([
  "/on-call-page/pass-on/alert-episode/*",
  "/workspace-channel-link/alert-episode/*",
]);

const pageProps: PageComponentProps = {
  pageRoute: new Route("/alerts"),
  currentProject: null,
  hasPaymentMethod: false,
};

interface EpisodeSpec {
  severity?: AlertSeverity | null | undefined;
  state?: AlertState | null | undefined;
}

type BuildSeverityFunction = (
  name: string | null,
  color: Color | null,
) => AlertSeverity;

const buildSeverity: BuildSeverityFunction = (
  name: string | null,
  color: Color | null,
): AlertSeverity => {
  const severity: AlertSeverity = new AlertSeverity();
  severity.id = new ObjectID("33333333-3333-4333-8333-333333333333");

  if (name) {
    severity.name = name;
  }

  if (color) {
    severity.color = color;
  }

  return severity;
};

type BuildStateFunction = (
  name: string | null,
  color: Color | null,
) => AlertState;

const buildState: BuildStateFunction = (
  name: string | null,
  color: Color | null,
): AlertState => {
  const state: AlertState = new AlertState();
  state.id = new ObjectID("44444444-4444-4444-8444-444444444444");

  if (name) {
    state.name = name;
  }

  if (color) {
    state.color = color;
  }

  return state;
};

/*
 * A row shaped like what the API actually returns for an episode created with
 * `{"title": "..."}` and nothing else: a title, a number, a state assigned by
 * AlertEpisodeService.onBeforeCreate, and no severity at all.
 */
type BuildEpisodeFunction = (spec: EpisodeSpec) => AlertEpisode;

const buildEpisode: BuildEpisodeFunction = (
  spec: EpisodeSpec,
): AlertEpisode => {
  const episode: AlertEpisode = new AlertEpisode();
  episode.id = new ObjectID(EPISODE_ID);
  episode.projectId = new ObjectID(PROJECT_ID);
  episode.title = "episode without severity";
  episode.episodeNumber = 7;
  episode.episodeNumberWithPrefix = "#7";
  episode.alertCount = 0;
  episode.createdAt = new Date("2026-01-01T00:00:00.000Z");

  if (spec.severity) {
    episode.alertSeverity = spec.severity;
  }

  if (spec.state) {
    episode.currentAlertState = spec.state;
  }

  return episode;
};

type EmptyListFunction = () => {
  data: Array<unknown>;
  count: number;
  skip: number;
  limit: number;
};

const emptyList: EmptyListFunction = () => {
  return {
    data: [],
    count: 0,
    skip: 0,
    limit: 0,
  };
};

// The page is drawn, down to its details card's own read.
const waitForDetails: () => Promise<void> = async (): Promise<void> => {
  await screen.findByText("Episode Number");
};

type RenderPageFunction = (spec: EpisodeSpec) => Promise<void>;

const renderPage: RenderPageFunction = async (
  spec: EpisodeSpec,
): Promise<void> => {
  getItemMock.mockResolvedValue(buildEpisode(spec) as never);

  render(<AlertEpisodeView {...pageProps} />);

  await waitForDetails();
};

/*
 * Detail renders each field as <container><FieldLabel/><value/></container>,
 * and FieldLabel's root is the only div.space-y-1 in that subtree. Walking up
 * from the label and taking the sibling is what a person reading the row does.
 * The compact style the overview uses keeps exactly that shape.
 */
type FieldValueElementFunction = (title: string) => HTMLElement;

const fieldValueElement: FieldValueElementFunction = (
  title: string,
): HTMLElement => {
  const label: HTMLElement = screen.getByText(title);
  const labelRoot: Element | null = label.closest("div.space-y-1");
  const container: HTMLElement | null | undefined = labelRoot?.parentElement;

  if (!container) {
    throw new Error(`Could not find the field container for "${title}"`);
  }

  const value: Element | undefined = container.children[1];

  if (!value) {
    throw new Error(`The field "${title}" rendered no value element`);
  }

  return value as HTMLElement;
};

type FieldValueFunction = (title: string) => string;

const fieldValue: FieldValueFunction = (title: string): string => {
  return (fieldValueElement(title).textContent || "").trim();
};

// What the page handed its header, last.
const headerProps: () => Record<string, any> = (): Record<string, any> => {
  return changeStateProps.current!;
};

type ExpectNoCrashFunction = () => void;

/*
 * Two separate claims, and both matter:
 *  - the app level ErrorBoundary copy is nowhere on the page, and
 *  - Detail never had to swallow a throw, so the page itself is null safe
 *    rather than being rescued by the framework guard.
 */
const expectNoCrash: ExpectNoCrashFunction = (): void => {
  expect(screen.queryByText("This page stopped working")).toBeNull();
  expect(screen.queryByText(/Part of this page ran into a problem/)).toBeNull();

  const swallowed: Array<unknown> = loggerErrorMock.mock.calls.filter(
    (call: Array<unknown>): boolean => {
      return String(call[0]).includes("threw and was ignored");
    },
  );

  expect(swallowed).toEqual([]);
};

type CallsForModelFunction = (modelType: unknown) => Array<Array<any>>;

const listCallsFor: CallsForModelFunction = (
  modelType: unknown,
): Array<Array<any>> => {
  return getListMock.mock.calls.filter((call: Array<any>): boolean => {
    return call[0]?.modelType === modelType;
  });
};

const MEMBER_ID: string = "88888888-8888-4888-8888-888888888888";

type ServeMemberFunction = (title: string) => void;

/*
 * One member, served the way the API serves it: the episode's membership row,
 * then the alert it names. Every other read is empty.
 */
const serveMember: ServeMemberFunction = (title: string): void => {
  const membership: AlertEpisodeMember = new AlertEpisodeMember();
  membership.alertEpisodeId = new ObjectID(EPISODE_ID);
  membership.alertId = new ObjectID(MEMBER_ID);

  const member: Alert = new Alert();
  member.id = new ObjectID(MEMBER_ID);
  member.title = title;
  member.createdAt = new Date("2026-01-01T00:05:00.000Z");

  getListMock.mockImplementation((...args: Array<any>) => {
    const modelType: unknown = args[0]?.modelType;

    if (modelType === AlertEpisodeMember) {
      return Promise.resolve({
        data: [membership],
        count: 1,
        skip: 0,
        limit: 1,
      });
    }

    if (modelType === Alert) {
      return Promise.resolve({ data: [member], count: 1, skip: 0, limit: 1 });
    }

    return Promise.resolve(emptyList());
  });
};

type FailNextReadFunction = (modelType: unknown, message: string) => void;

// The next read of this model fails; every other read answers as before.
const failNextRead: FailNextReadFunction = (
  modelType: unknown,
  message: string,
): void => {
  const answer: ((...args: Array<any>) => any) | undefined =
    getListMock.getMockImplementation();
  let hasFailed: boolean = false;

  getListMock.mockImplementation((...args: Array<any>) => {
    if (!hasFailed && args[0]?.modelType === modelType) {
      hasFailed = true;
      return Promise.reject(new Error(message));
    }

    return answer ? answer(...args) : Promise.resolve(emptyList());
  });
};

beforeEach((): void => {
  getItemMock.mockReset();
  getListMock.mockReset();
  getCommonHeadersMock.mockReset();
  loggerErrorMock.mockReset();
  changeStateProps.current = null;
  changeStateHistory.length = 0;
  // The project's states are read through the cache (#12706): each test reads its own.
  ModelListCache.invalidateAll();

  getListMock.mockResolvedValue(emptyList() as never);
  getCommonHeadersMock.mockReturnValue({} as never);

  const path: string = `/dashboard/${PROJECT_ID}/alerts/episodes/${EPISODE_ID}`;

  window.history.pushState({}, "", path);
  Navigation.setLocation({
    pathname: path,
    search: "",
    hash: "",
    state: null,
    key: "test",
  } as Location);

  jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);
  jest
    .spyOn(PermissionUtil, "getAllPermissions")
    .mockReturnValue([Permission.ProjectAdmin]);
});

afterEach((): void => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Alert Episode detail page: without a severity or a state (issue #3374)", () => {
  test.each([
    ["neither on the row", {}],
    ["both explicitly null", { alertSeverity: null, currentAlertState: null }],
  ])(
    "opens with %s, and says the rest of the episode",
    async (_missing: string, row: Record<string, null>) => {
      getItemMock.mockResolvedValue(
        Object.assign(buildEpisode({}), row) as never,
      );

      render(<AlertEpisodeView {...pageProps} />);
      await waitForDetails();

      expect(fieldValue("Episode Number")).toContain("#7");
      expect(fieldValue("Alert Count")).toEqual("0");
      // An episode with no grouping rule is a manual one, not a crash.
      expect(fieldValue("Grouping Rule")).toEqual("Manual Episode");
      // The ID is no longer a field of the card: it is the card's ID line.
      expect(screen.queryByText("Episode ID")).toBeNull();
      expect(screen.getByTestId("detail-id-value")).toHaveTextContent(
        EPISODE_ID,
      );
      expectNoCrash();
    },
  );

  // Said once, in the header: its state, its severity and who opened it.
  test("the card says nothing the header says", async () => {
    await renderPage({
      severity: buildSeverity("Critical", new Color("#ef4444")),
      state: buildState("Created", new Color("#4b5563")),
    });

    expect(screen.queryByText("Current State")).toBeNull();
    expect(screen.queryByText("Episode Severity")).toBeNull();
    expect(screen.queryByText("Created By")).toBeNull();
    expect(screen.queryByText("Critical")).toBeNull();
    expect(screen.queryByTestId("pill")).toBeNull();
    // Nor does the card read them.
    for (const call of getItemMock.mock.calls) {
      expect(call[0].select).not.toHaveProperty("alertSeverity");
      expect(call[0].select).not.toHaveProperty("currentAlertState");
    }
    expectNoCrash();
  });
});

describe("Alert Episode overview: details column", () => {
  test("uses the compact single-column style with the episode ID on a line under the fields", async () => {
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    const numberRow: HTMLElement | null | undefined = screen
      .getByText("Episode Number")
      .closest("div.space-y-1")?.parentElement;
    const grid: HTMLElement | null | undefined = numberRow?.parentElement;

    expect(grid).toHaveClass("grid", "grid-cols-1", "divide-y");
    expect(grid).toHaveClass("sm:grid-cols-1");
    expect(numberRow).toHaveClass("py-3");

    const rowTitles: Array<string> = Array.from(grid!.children).map(
      (row: Element): string => {
        return (row.querySelector("label")?.textContent || "").trim();
      },
    );

    // "Created At" is not a row any more: it is on the ID line below.
    expect(rowTitles).toEqual([
      "Episode Number",
      "Alert Count",
      "Grouping Rule",
      "On-Call Policies",
      "Labels",
    ]);

    /*
     * The episode's ID used to be the last row, a full-width UUID pill. It
     * is the small line under the rows now: "ID", the start of the ID (all
     * of it in the text, clipped), and a copy button. When the episode was
     * created, a row of its own until then, sits on the same line after it.
     */
    const recordLine: HTMLElement = screen.getByTestId("detail-record-line");
    const idLine: HTMLElement = screen.getByTestId("detail-id-line");
    const created: HTMLElement = screen.getByTestId("detail-created-at");

    expect(grid!.nextElementSibling).toBe(recordLine);
    expect(recordLine.parentElement).toHaveAttribute(
      "id",
      "model-detail-episodes",
    );
    expect(recordLine).toHaveClass(
      "mt-3",
      "border-t",
      "border-gray-100",
      "pt-3",
    );
    expect(Array.from(recordLine.children)).toEqual([idLine, created]);
    expect(
      within(created).getByTestId("detail-created-at-label"),
    ).toHaveTextContent("Created");
    expect(
      within(created).getByTestId("detail-created-at-value"),
    ).toHaveAttribute("datetime", "2026-01-01T00:00:00.000Z");
    expect(
      within(created).getByTestId("detail-created-at-value"),
    ).toHaveTextContent(
      OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
        new Date("2026-01-01T00:00:00.000Z"),
      ),
    );
    expect(within(idLine).getByTestId("detail-id-label")).toHaveTextContent(
      "ID",
    );
    expect(within(idLine).getByTestId("detail-id-value")).toHaveTextContent(
      EPISODE_ID,
    );
    expect(
      within(idLine).getByRole("button", { name: "Copy ID to clipboard" }),
    ).toBeInTheDocument();
    expect(recordLine.querySelector("label")).toBeNull();
    expectNoCrash();
  });

  test("no longer repeats the title the header already shows", async () => {
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    expect(screen.queryByText("Episode Title")).toBeNull();
    expect(screen.queryByText("Last Alert Added At")).toBeNull();
    // The number is plain text now, not a hand-rolled SVG chip.
    const numberRow: HTMLElement | null | undefined = screen
      .getByText("Episode Number")
      .closest("div.space-y-1")?.parentElement;

    expect(numberRow?.querySelector("svg")).toBeNull();
  });
  /*
   * The details card sits in a ~300px column. Its old side-by-side header put
   * "Edit Alert Episode" beside the title and squeezed the title and description
   * into a column a word or two wide. Stacked, the title and a short Edit
   * share the first row - Edit at the right - and the description runs under
   * them. (Every card has a header now, so this one is found by its title.)
   */
  test("stacks the details card header and keeps a short, gated Edit button", async () => {
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    const header: HTMLElement = await waitFor(() => {
      return screen
        .getByText("Episode Details")
        .closest("[data-testid='card-header']") as HTMLElement;
    });

    expect(header).toHaveAttribute("data-header-layout", "stacked");
    expect(within(header).getByText("Episode Details")).toBeInTheDocument();
    expect(
      within(header).getByText("Key facts about this episode."),
    ).toBeInTheDocument();

    const actions: HTMLElement = await waitFor(() => {
      return within(header).getByTestId("card-header-actions");
    });
    const edit: HTMLElement = within(actions).getByRole("button", {
      name: "Edit",
    });

    // Edit is on the title's row, after the title: at the right.
    expect(within(header).getByTestId("card-header-title-row")).toBe(
      actions.parentElement,
    );
    expect(actions.parentElement?.lastElementChild).toBe(actions);

    expect(edit).not.toBeDisabled();
    expect(screen.queryByText("Edit Alert Episode")).toBeNull();
    expect(
      screen.queryByText("Here are more details for this episode."),
    ).toBeNull();
    expectNoCrash();
  });
});

describe("Alert Episode overview: loading and layout", () => {
  test("shows the overview skeleton and fires every page request at once", async () => {
    getListMock.mockReturnValue(new Promise<never>(() => {}) as never);
    getItemMock.mockReturnValue(new Promise<never>(() => {}) as never);

    render(<AlertEpisodeView {...pageProps} />);

    const status: HTMLElement = screen.getByRole("status");

    expect(status).toHaveTextContent("Loading episode");
    // The page has no tiles, so the skeleton holds no place for any.
    expect(screen.queryByTestId("event-overview-skeleton-stats")).toBeNull();

    // Nothing below the skeleton mounts (and fetches) until the page is ready.
    expect(screen.queryByText("Episode Number")).toBeNull();
    expect(changeStateProps.current).toBeNull();

    /*
     * All four requests are in flight together rather than one after another.
     * The first member's snapshot starts with the episode's membership; its
     * alert read follows that one.
     */
    expect(listCallsFor(AlertEpisodeMember)).toHaveLength(1);
    expect(listCallsFor(Alert)).toHaveLength(0);
    expect(listCallsFor(AlertEpisodeStateTimeline)).toHaveLength(1);
    expect(listCallsFor(AlertState)).toHaveLength(1);
    expect(getItemMock).toHaveBeenCalledTimes(1);
  });

  test("reads the first member's telemetry snapshot by the membership, earliest created", async () => {
    serveMember("First member");

    await renderPage({});

    await waitFor((): void => {
      expect(
        listCallsFor(Alert).find((call: Array<any>): boolean => {
          return call[0].limit === 1;
        }),
      ).toBeDefined();
    });

    const membershipCall: Array<any> = listCallsFor(AlertEpisodeMember)[0]!;

    expect(membershipCall[0].query.alertEpisodeId.toString()).toBe(EPISODE_ID);
    expect(membershipCall[0].select).toEqual({ alertId: true });

    const firstMemberCall: Array<any> = listCallsFor(Alert).find(
      (call: Array<any>): boolean => {
        return call[0].limit === 1;
      },
    )!;

    /*
     * By id, from the membership: the alert's own alertEpisodeId names only the
     * latest episode it is in.
     */
    expect(Object.keys(firstMemberCall[0].query)).toEqual(["_id"]);
    expect(firstMemberCall[0].query._id).toBeInstanceOf(Includes);
    expect(firstMemberCall[0].query._id.values).toEqual([MEMBER_ID]);
    expect(firstMemberCall[0].select).toEqual({
      _id: true,
      telemetryQuery: true,
      seriesLabels: true,
      createdAt: true,
    });
    // Alerts have no declaredAt: the earliest created alert comes first.
    expect(firstMemberCall[0].sort).toEqual({
      createdAt: SortOrder.Ascending,
    });
  });

  test("a membership the reader may not read leaves out only the snapshot", async () => {
    getListMock.mockImplementation((...args: Array<any>) => {
      if (args[0]?.modelType === AlertEpisodeMember) {
        return Promise.reject(new Error("No permission to read memberships"));
      }

      return Promise.resolve(emptyList());
    });

    // The page loads: the details card only renders on a loaded page.
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    expect(changeStateProps.current).not.toBeNull();
    expect(screen.queryByText(/Couldn't refresh episode timings/)).toBeNull();
    expect(listCallsFor(Alert)).toHaveLength(0);

    // The member card, which cannot do without it, says why.
    await waitFor((): void => {
      expect(
        screen.getByText("No permission to read memberships"),
      ).toBeInTheDocument();
    });
    expectNoCrash();
  });

  test("renders the header and the member list, and no card of times between them", async () => {
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    expect(changeStateProps.current?.["episodeId"].toString()).toBe(EPISODE_ID);
    /*
     * The times stand under the states they belong to, in the header, and
     * how many alerts it holds is in the details card and over the list.
     */
    expect(screen.queryByText("Acknowledged in")).toBeNull();
    expect(screen.queryByText("Resolved in")).toBeNull();
    expect(fieldValue("Alert Count")).toBe("0");

    await waitFor((): void => {
      expect(
        screen.getByText("No alerts in this episode yet"),
      ).toBeInTheDocument();
    });

    // The page's snapshot and the member card each read the membership.
    expect(listCallsFor(AlertEpisodeMember)).toHaveLength(2);

    for (const call of listCallsFor(AlertEpisodeMember)) {
      expect(call[0].query.alertEpisodeId.toString()).toBe(EPISODE_ID);
    }

    // No members, so no alerts to read.
    expect(listCallsFor(Alert)).toHaveLength(0);
    expectNoCrash();
  });

  test("the member list shows the newest members by the membership", async () => {
    serveMember("Grouped alert");

    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    await screen.findByRole("link", { name: "Grouped alert" });

    const memberCall: Array<any> = listCallsFor(Alert).find(
      (call: Array<any>): boolean => {
        return call[0].limit === 8;
      },
    )!;

    expect(Object.keys(memberCall[0].query)).toEqual(["_id"]);
    expect(memberCall[0].query._id.values).toEqual([MEMBER_ID]);
    expect(memberCall[0].sort).toEqual({ createdAt: SortOrder.Descending });
    expect(screen.getByTestId("episode-members-count")).toHaveTextContent(
      "1 alert",
    );
    expectNoCrash();
  });

  test("a state change refreshes the page in place instead of unmounting it", async () => {
    serveMember("Member before the change");

    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    await screen.findByRole("link", { name: "Member before the change" });

    const timelineCallsBefore: number = listCallsFor(
      AlertEpisodeStateTimeline,
    ).length;
    const memberCallsBefore: number = listCallsFor(Alert).filter(
      (call: Array<any>): boolean => {
        return call[0].limit === 8;
      },
    ).length;
    const detailFetchesBefore: number = getItemMock.mock.calls.length;

    let pending: Promise<void> | undefined;

    act(() => {
      pending = changeStateProps.current!["onActionComplete"]();
    });

    // No skeleton, no loader: the details card and the list stay on screen.
    expect(screen.queryByText("Loading episode")).toBeNull();
    expect(screen.getByText("Episode Number")).toBeInTheDocument();

    await act(async () => {
      await pending;
    });

    await waitFor((): void => {
      expect(listCallsFor(AlertEpisodeStateTimeline).length).toBe(
        timelineCallsBefore + 1,
      );
      // The member list reloads too: member states moved with the episode.
      expect(
        listCallsFor(Alert).filter((call: Array<any>): boolean => {
          return call[0].limit === 8;
        }).length,
      ).toBe(memberCallsBefore + 1);
      // The page's own read plus the details card's.
      expect(getItemMock.mock.calls.length).toBeGreaterThanOrEqual(
        detailFetchesBefore + 2,
      );
    });

    expect(screen.getByText("Episode Number")).toBeInTheDocument();
    expectNoCrash();
  });

  test("a failed first load offers a retry that recovers", async () => {
    getItemMock.mockResolvedValue(buildEpisode({}) as never);
    failNextRead(AlertEpisodeStateTimeline, "Episode service down");

    render(<AlertEpisodeView {...pageProps} />);

    await waitFor((): void => {
      expect(screen.getByText("Episode service down")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("refresh-button"));

    await waitForDetails();

    expect(screen.queryByText("Episode service down")).toBeNull();
  });

  test("a failed refresh keeps the page and says so inline", async () => {
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    failNextRead(AlertEpisodeStateTimeline, "Timeline unavailable");

    await act(async () => {
      await changeStateProps.current!["onActionComplete"]();
    });

    await waitFor((): void => {
      expect(screen.getByRole("alert")).toHaveTextContent(
        "Couldn't refresh episode timings: Timeline unavailable",
      );
    });

    expect(screen.getByText("Episode Number")).toBeInTheDocument();
  });
});

/*
 * #12706: the page reads the project's states once, through the cache, and
 * hands them and the timeline to its header, which then reads neither
 * (EpisodeHeaderHandedItsStates) - as an alert's page does (#12443).
 */
describe("Alert Episode overview: the project's states, read once", () => {
  // The project's states, and the episode's timeline through them.
  const serveStates: () => {
    states: Array<AlertState>;
    timeline: Array<AlertEpisodeStateTimeline>;
  } = (): {
    states: Array<AlertState>;
    timeline: Array<AlertEpisodeStateTimeline>;
  } => {
    const ackState: AlertState = new AlertState();
    ackState.id = new ObjectID(ACK_STATE_ID);
    ackState.name = "Acknowledged";
    ackState.isAcknowledgedState = true;

    const resolvedState: AlertState = new AlertState();
    resolvedState.id = new ObjectID(RESOLVED_STATE_ID);
    resolvedState.name = "Resolved";
    resolvedState.isResolvedState = true;

    const ackTimeline: AlertEpisodeStateTimeline =
      new AlertEpisodeStateTimeline();
    ackTimeline.alertStateId = new ObjectID(ACK_STATE_ID);
    ackTimeline.startsAt = new Date("2026-01-01T00:10:00.000Z");

    const states: Array<AlertState> = [ackState, resolvedState];
    const timeline: Array<AlertEpisodeStateTimeline> = [ackTimeline];

    getListMock.mockImplementation((...args: Array<any>) => {
      const modelType: unknown = args[0]?.modelType;

      if (modelType === AlertState) {
        return Promise.resolve({
          data: states,
          count: states.length,
          skip: 0,
          limit: states.length,
        });
      }

      if (modelType === AlertEpisodeStateTimeline) {
        return Promise.resolve({
          data: timeline,
          count: timeline.length,
          skip: 0,
          limit: timeline.length,
        });
      }

      return Promise.resolve(emptyList());
    });

    return { states, timeline };
  };

  test("reads them once on a first load, through the cache, and hands them and the timeline to the header", async () => {
    const served: {
      states: Array<AlertState>;
      timeline: Array<AlertEpisodeStateTimeline>;
    } = serveStates();

    await renderPage({});

    await waitFor((): void => {
      expect(changeStateProps.current).not.toBeNull();
    });

    expect(listCallsFor(AlertState)).toHaveLength(1);
    expect(listCallsFor(AlertEpisodeStateTimeline)).toHaveLength(1);

    // As an alert's page reads them: the project's, every flag, archived too.
    const request: Record<string, any> = listCallsFor(AlertState)[0]![0];

    expect(request["query"]).toEqual({
      projectId: new ObjectID(PROJECT_ID),
    });
    expect(request["select"]).toEqual(
      expect.objectContaining({
        name: true,
        color: true,
        order: true,
        isCreatedState: true,
        isAcknowledgedState: true,
        isResolvedState: true,
        isArchived: true,
      }),
    );

    expect(changeStateProps.current!["states"]).toEqual(served.states);
    expect(changeStateProps.current!["stateTimeline"]).toEqual(served.timeline);
  });

  test("a state action reads the timeline again, and not the states", async () => {
    const served: {
      states: Array<AlertState>;
      timeline: Array<AlertEpisodeStateTimeline>;
    } = serveStates();

    await renderPage({});

    await waitFor((): void => {
      expect(changeStateProps.current).not.toBeNull();
    });

    await act(async () => {
      await changeStateProps.current!["onActionComplete"]();
    });

    expect(listCallsFor(AlertEpisodeStateTimeline)).toHaveLength(2);
    expect(listCallsFor(AlertState)).toHaveLength(1);
    // The header still holds the states the page read first.
    expect(changeStateProps.current!["states"]).toEqual(served.states);
  });

  test("an episode opened again within the minute reads no states", async () => {
    serveStates();

    await renderPage({});
    cleanup();

    await renderPage({});

    await waitFor((): void => {
      expect(changeStateProps.current).not.toBeNull();
    });

    expect(listCallsFor(AlertState)).toHaveLength(1);
    // Its timeline is its own: read each time.
    expect(listCallsFor(AlertEpisodeStateTimeline)).toHaveLength(2);
  });

  test("a change on the Alert States settings page drops them: the next open reads them", async () => {
    serveStates();

    await renderPage({});
    cleanup();

    // What AlertState's settings page does once it changes one.
    ModelListCache.invalidate(AlertState);

    await renderPage({});

    await waitFor((): void => {
      expect(listCallsFor(AlertState)).toHaveLength(2);
    });
  });
});

describe("Alert Episode overview: who owns it, and what happened", () => {
  beforeEach((): void => {
    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID(PROJECT_ID));
  });

  test("names its owners first in the header, and no commander: alert episodes have no roles", async () => {
    const ownerTeam: AlertEpisodeOwnerTeam = new AlertEpisodeOwnerTeam();
    const team: Team = new Team();
    team._id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
    team.name = "Payments";
    ownerTeam.team = team;

    getListMock.mockImplementation((...args: Array<any>) => {
      if (args[0]?.modelType === AlertEpisodeOwnerTeam) {
        return Promise.resolve({
          data: [ownerTeam],
          count: 1,
          skip: 0,
          limit: 1,
        });
      }

      return Promise.resolve(emptyList());
    });

    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    await waitFor((): void => {
      expect(
        (
          (changeStateProps.current?.["peopleFacts"] as
            | Array<EventStatusFact>
            | undefined) || []
        ).map((fact: EventStatusFact): string => {
          return fact.label;
        }),
      ).toEqual(["Owners"]);
    });

    const ownerReads: Array<Array<any>> = getListMock.mock.calls.filter(
      (call: Array<any>): boolean => {
        return (
          call[0]?.modelType === AlertEpisodeOwnerUser ||
          call[0]?.modelType === AlertEpisodeOwnerTeam
        );
      },
    );

    expect(ownerReads).toHaveLength(2);

    for (const call of ownerReads) {
      expect(call[0].query.alertEpisodeId.toString()).toBe(EPISODE_ID);
    }

    const owners: EventStatusFact = (
      changeStateProps.current!["peopleFacts"] as Array<EventStatusFact>
    )[0]!;
    // An open episode's owners end with the place to add more: a link.
    const rendered: ReturnType<typeof render> = render(
      <MemoryRouter>{owners.value}</MemoryRouter>,
    );

    expect(rendered.container).toHaveTextContent("Payments");
    expectNoCrash();
  });

  test("what happened leads the page, with the episode's own description and root cause", async () => {
    const episode: AlertEpisode = buildEpisode({
      state: buildState("Created", new Color("#4b5563")),
    });
    episode.description = "Five payment webhook alerts in ten minutes.";
    episode.rootCause = "The ledger timeout was lowered to 1s.";
    getItemMock.mockResolvedValue(episode as never);

    render(<AlertEpisodeView {...pageProps} />);

    const card: HTMLElement = await screen.findByTestId("what-happened");

    await waitFor((): void => {
      expect(card).toHaveTextContent(
        "Five payment webhook alerts in ten minutes.",
      );
      expect(card).toHaveTextContent("The ledger timeout was lowered to 1s.");
    });

    const members: HTMLElement = await screen.findByText(
      "Alerts in this episode",
    );

    expect(
      card.compareDocumentPosition(members) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expectNoCrash();
  });
});

describe("Alert Episode overview: moving to another episode on the same route", () => {
  /*
   * The overview is an index route inside the episode layout, so moving to
   * another episode re-renders this page with a new id instead of remounting
   * it. The first render for the new id used to mount the header, the member
   * list and the details card for the new id over the previous episode's
   * numbers (each one fetching) before an effect flipped back to the skeleton.
   */
  const OTHER_EPISODE_ID: string = "99999999-9999-4999-8999-999999999999";

  type NavigateToFunction = (episodeId: string) => void;

  const navigateTo: NavigateToFunction = (episodeId: string): void => {
    const path: string = `/dashboard/${PROJECT_ID}/alerts/episodes/${episodeId}`;

    window.history.pushState({}, "", path);
    Navigation.setLocation({
      pathname: path,
      search: "",
      hash: "",
      state: null,
      key: "other",
    } as Location);
  };

  // The page's own timing read asks for resolvedAt; the details card does not.
  type IsPageReadFunction = (call: Array<any>) => boolean;

  const isPageRead: IsPageReadFunction = (call: Array<any>): boolean => {
    return call[0]?.select?.resolvedAt === true;
  };

  type ReadsForFunction = (
    episodeId: string,
    predicate: IsPageReadFunction,
  ) => number;

  const readsFor: ReadsForFunction = (
    episodeId: string,
    predicate: IsPageReadFunction,
  ): number => {
    return getItemMock.mock.calls.filter((call: Array<any>): boolean => {
      return call[0]?.id?.toString() === episodeId && predicate(call);
    }).length;
  };

  type ServeEpisodesFunction = (otherPageRead: Promise<AlertEpisode>) => void;

  const serveEpisodes: ServeEpisodesFunction = (
    otherPageRead: Promise<AlertEpisode>,
  ): void => {
    getItemMock.mockImplementation((...args: Array<any>) => {
      const request: Record<string, any> = args[0];

      if (request["id"]?.toString() === OTHER_EPISODE_ID && isPageRead(args)) {
        return otherPageRead;
      }

      const episode: AlertEpisode = buildEpisode({
        state: buildState("Created", new Color("#4b5563")),
      });

      if (request["id"]?.toString() === OTHER_EPISODE_ID) {
        episode.id = new ObjectID(OTHER_EPISODE_ID);
        episode.alertCount = 5;
      }

      return Promise.resolve(episode);
    });
  };

  test("shows the skeleton first and renders nothing for the new id before its numbers land", async () => {
    let resolveOther: (episode: AlertEpisode) => void = (): void => {};
    const otherPageRead: Promise<AlertEpisode> = new Promise<AlertEpisode>(
      (resolve: (episode: AlertEpisode) => void) => {
        resolveOther = resolve;
      },
    );

    serveEpisodes(otherPageRead);

    const view: ReturnType<typeof render> = render(
      <AlertEpisodeView {...pageProps} />,
    );

    await waitForDetails();

    const headerRendersBefore: number = changeStateHistory.length;

    navigateTo(OTHER_EPISODE_ID);
    view.rerender(<AlertEpisodeView {...pageProps} />);

    expect(screen.getByRole("status")).toHaveTextContent("Loading episode");
    expect(screen.queryByText("Episode Number")).toBeNull();

    await waitFor((): void => {
      expect(readsFor(OTHER_EPISODE_ID, isPageRead)).toBe(1);
    });

    // Neither the header nor the details card rendered for the new id yet.
    expect(
      changeStateHistory
        .slice(headerRendersBefore)
        .filter((props: Record<string, any>): boolean => {
          return props["episodeId"]?.toString() === OTHER_EPISODE_ID;
        }),
    ).toEqual([]);
    expect(
      readsFor(OTHER_EPISODE_ID, (call: Array<any>): boolean => {
        return !isPageRead(call);
      }),
    ).toBe(0);

    const otherEpisode: AlertEpisode = buildEpisode({});
    otherEpisode.id = new ObjectID(OTHER_EPISODE_ID);
    otherEpisode.alertCount = 5;

    await act(async () => {
      resolveOther(otherEpisode);
    });

    await waitForDetails();

    expect(headerProps()["episodeId"].toString()).toBe(OTHER_EPISODE_ID);
    expect(fieldValue("Alert Count")).toBe("5");

    // The details card mounted once for the new episode: one read, not two.
    expect(
      readsFor(OTHER_EPISODE_ID, (call: Array<any>): boolean => {
        return !isPageRead(call);
      }),
    ).toBe(1);
    expectNoCrash();
  });

  test("an action on the previous episode that finishes after the switch cannot cancel the next one's load", async () => {
    let resolveOther: (episode: AlertEpisode) => void = (): void => {};
    const otherPageRead: Promise<AlertEpisode> = new Promise<AlertEpisode>(
      (resolve: (episode: AlertEpisode) => void) => {
        resolveOther = resolve;
      },
    );

    serveEpisodes(otherPageRead);

    const view: ReturnType<typeof render> = render(
      <AlertEpisodeView {...pageProps} />,
    );

    await waitForDetails();

    // Handed to the previous episode's header, which can still call it.
    const previousOnActionComplete: () => Promise<void> =
      changeStateProps.current!["onActionComplete"];

    navigateTo(OTHER_EPISODE_ID);
    view.rerender(<AlertEpisodeView {...pageProps} />);

    await waitFor((): void => {
      expect(readsFor(OTHER_EPISODE_ID, isPageRead)).toBe(1);
    });

    const timelineReadsBefore: number = listCallsFor(
      AlertEpisodeStateTimeline,
    ).length;
    const previousPageReadsBefore: number = readsFor(EPISODE_ID, isPageRead);

    await act(async () => {
      await previousOnActionComplete();
    });

    // Nothing was read again for the episode the reader already left.
    expect(listCallsFor(AlertEpisodeStateTimeline).length).toBe(
      timelineReadsBefore,
    );
    expect(readsFor(EPISODE_ID, isPageRead)).toBe(previousPageReadsBefore);

    const otherEpisode: AlertEpisode = buildEpisode({});
    otherEpisode.id = new ObjectID(OTHER_EPISODE_ID);
    otherEpisode.alertCount = 5;

    await act(async () => {
      resolveOther(otherEpisode);
    });

    await waitForDetails();

    expect(headerProps()["episodeId"].toString()).toBe(OTHER_EPISODE_ID);
    expect(fieldValue("Alert Count")).toBe("5");
  });
});
