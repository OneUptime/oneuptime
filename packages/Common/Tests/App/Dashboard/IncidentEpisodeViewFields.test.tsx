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
 * Issue #3374: an Incident Episode created without a severity - which the REST
 * API allows, since only `title` is required and incidentSeverityId is a
 * nullable column - listed fine but could not be opened. The severity field's
 * getElement threw BadDataException("Episode Severity not found") from inside
 * Detail's own render, so the whole route was replaced by the app level
 * "Something went wrong" boundary. The only recovery was deleting the episode,
 * which detached every member incident.
 *
 * These tests drive the real page against a fake server and assert what a
 * person actually sees: the Episode Severity row, holding a placeholder.
 *
 * The current state field had the identical shape. Its FK is NOT NULL, but the
 * relation is nullable with orphanedRowAction "nullify" and nothing stops an
 * in-use IncidentState from being soft deleted - so it is covered here too.
 *
 * Detail now also swallows a throwing field renderer as a last resort. That
 * guard must NOT be what makes these pass: every case asserts the page never
 * logged "threw and was ignored", which is how a regression at the page level
 * stays visible instead of being quietly absorbed by the framework.
 *
 * The overview itself was later redesigned (header, stat bar, member list,
 * compact details column), so the last describe blocks pin that layout's
 * behaviour against the same fake server.
 */

const EPISODE_ID: string = "11111111-1111-4111-8111-111111111111";
const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const ACK_STATE_ID: string = "66666666-6666-4666-8666-666666666666";
const RESOLVED_STATE_ID: string = "77777777-7777-4777-8777-777777777777";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const getCommonHeadersMock: MockFunction = getJestMockFunction();
const loggerErrorMock: MockFunction = getJestMockFunction();
// The header's Assign gives the role with a create, as the roles card does.
const createMock: MockFunction = getJestMockFunction();

// The last props the stubbed header was rendered with.
const changeStateProps: { current: Record<string, any> | null } = {
  current: null,
};

// Every set of props the stubbed header was rendered with, in order.
const changeStateHistory: Array<Record<string, any>> = [];

// The last props the stubbed roles card was rendered with.
const rolesProps: { current: Record<string, any> | null } = {
  current: null,
};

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
      create: (...args: Array<any>) => {
        return createMock(...args);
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
 * The page's three heavy children each drive their own API traffic and none of
 * them renders a detail field. Stubbing them keeps this suite pointed at the
 * Episode Details card, which is where #3374 lives. The header stub records
 * its props so the layout tests can drive a state change.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/IncidentEpisode/ChangeState",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/IncidentEpisode/IncidentEpisodeMemberRoleAssignment",
  () => {
    return {
      __esModule: true,
      default: (props: Record<string, any>) => {
        rolesProps.current = props;
        return null;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/IncidentEpisode/IncidentEpisodeFeed",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

import IncidentEpisodeView from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/EpisodeView/Index";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeMember from "../../../Models/DatabaseModels/IncidentEpisodeMember";
import IncidentEpisodeStateTimeline from "../../../Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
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
import {
  EMPTY_VALUE_MARK,
  EMPTY_VALUE_TEST_ID,
} from "../../../UI/Components/Detail/EmptyValue";
import IncidentEpisodeOwnerTeam from "../../../Models/DatabaseModels/IncidentEpisodeOwnerTeam";
import IncidentEpisodeOwnerUser from "../../../Models/DatabaseModels/IncidentEpisodeOwnerUser";
import Team from "../../../Models/DatabaseModels/Team";
import User from "../../../Models/DatabaseModels/User";
import Name from "../../../Types/Name";
import IconProp from "../../../Types/Icon/IconProp";
import { EventStatusFact } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import { EventRolesSnapshot } from "../../../../App/FeatureSet/Dashboard/src/Utils/EventPeople";
import { getEventStartTileText } from "../../../../App/FeatureSet/Dashboard/src/Utils/EventOverview";
import IncidentEpisodeRoleMember from "../../../Models/DatabaseModels/IncidentEpisodeRoleMember";
import {
  PeoplePickerKind,
  PeoplePickerOption,
} from "../../../UI/Components/PeoplePicker/PeoplePickerTypes";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

/*
 * Reads the page makes that these tests leave unanswered: refused at
 * once, as the network refused them, and taken as reads it could not
 * make (Tests/Helpers/RealNetworkRequests.ts).
 */
refuseRequestsTo([
  "/on-call-page/pass-on/incident-episode/*",
  "/workspace-channel-link/incident-episode/*",
]);

const pageProps: PageComponentProps = {
  pageRoute: new Route("/incidents"),
  currentProject: null,
  hasPaymentMethod: false,
};

interface EpisodeSpec {
  severity?: IncidentSeverity | null | undefined;
  state?: IncidentState | null | undefined;
  isManuallyCreated?: boolean | undefined;
}

type BuildSeverityFunction = (
  name: string | null,
  color: Color | null,
) => IncidentSeverity;

const buildSeverity: BuildSeverityFunction = (
  name: string | null,
  color: Color | null,
): IncidentSeverity => {
  const severity: IncidentSeverity = new IncidentSeverity();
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
) => IncidentState;

const buildState: BuildStateFunction = (
  name: string | null,
  color: Color | null,
): IncidentState => {
  const state: IncidentState = new IncidentState();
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
 * IncidentEpisodeService.onBeforeCreate, and no severity at all.
 */
type BuildEpisodeFunction = (spec: EpisodeSpec) => IncidentEpisode;

const buildEpisode: BuildEpisodeFunction = (
  spec: EpisodeSpec,
): IncidentEpisode => {
  const episode: IncidentEpisode = new IncidentEpisode();
  episode.id = new ObjectID(EPISODE_ID);
  episode.projectId = new ObjectID(PROJECT_ID);
  episode.title = "episode without severity";
  episode.episodeNumber = 7;
  episode.episodeNumberWithPrefix = "#7";
  episode.incidentCount = 0;
  episode.createdAt = new Date("2026-01-01T00:00:00.000Z");
  // The column's default: nobody made it by hand.
  episode.isManuallyCreated = spec.isManuallyCreated ?? false;

  if (spec.severity) {
    episode.incidentSeverity = spec.severity;
  }

  if (spec.state) {
    episode.currentIncidentState = spec.state;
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

type RenderPageFunction = (spec: EpisodeSpec) => Promise<void>;

const renderPage: RenderPageFunction = async (
  spec: EpisodeSpec,
): Promise<void> => {
  getItemMock.mockResolvedValue(buildEpisode(spec) as never);

  render(<IncidentEpisodeView {...pageProps} />);

  await waitFor((): void => {
    expect(screen.getByText("Episode Severity")).toBeInTheDocument();
  });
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

/*
 * A field the episode has no value for. The page draws a bare "-" for it,
 * and since 3e034e6b7f2 the card draws that as its own empty value: the
 * dash every empty field is, read out as "Not set" (Detail/EmptyValue).
 * It is all that field's row says.
 */
type ExpectEmptyFieldFunction = (title: string) => void;

const expectEmptyField: ExpectEmptyFieldFunction = (title: string): void => {
  const empty: HTMLElement = within(fieldValueElement(title)).getByTestId(
    EMPTY_VALUE_TEST_ID,
  );

  expect(within(empty).getByText(EMPTY_VALUE_MARK)).toHaveAttribute(
    "aria-hidden",
    "true",
  );
  expect(fieldValue(title)).toEqual((empty.textContent || "").trim());
};

type PillForFunction = (title: string) => HTMLElement;

const pillFor: PillForFunction = (title: string): HTMLElement => {
  const label: HTMLElement = screen.getByText(title);
  const labelRoot: Element | null = label.closest("div.space-y-1");
  const pill: HTMLElement | null | undefined =
    labelRoot?.parentElement?.querySelector<HTMLElement>(
      '[data-testid="pill"]',
    );

  if (!pill) {
    throw new Error(`The field "${title}" rendered no pill`);
  }

  return pill;
};

// The pill is a tint of its colour; its dot is the colour itself.
type PillColorFunction = (pill: HTMLElement) => string;

const pillColor: PillColorFunction = (pill: HTMLElement): string => {
  const dot: HTMLElement | null = pill.querySelector<HTMLElement>(
    '[data-testid="pill-dot"]',
  );

  if (!dot) {
    throw new Error("The pill rendered no dot");
  }

  return dot.style.backgroundColor;
};

// A stat bar cell: label span -> label row -> cell; the value is the 2nd child.
type StatValueFunction = (label: string) => string;

const statValue: StatValueFunction = (label: string): string => {
  const cell: HTMLElement | null | undefined =
    screen.getByText(label).parentElement?.parentElement;

  return (cell?.children[1]?.textContent || "").trim();
};

// Everything a stat tile says: its label, value, note and description.
const statCellText: StatValueFunction = (label: string): string => {
  const cell: HTMLElement | null | undefined = within(
    screen.getByRole("group", { name: "Episode timing" }),
  ).getByText(label).parentElement?.parentElement;

  return (cell?.textContent || "").trim();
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
 * then the incident it names. Every other read is empty.
 */
const serveMember: ServeMemberFunction = (title: string): void => {
  const membership: IncidentEpisodeMember = new IncidentEpisodeMember();
  membership.incidentEpisodeId = new ObjectID(EPISODE_ID);
  membership.incidentId = new ObjectID(MEMBER_ID);

  const member: Incident = new Incident();
  member.id = new ObjectID(MEMBER_ID);
  member.title = title;
  member.declaredAt = new Date("2026-01-01T00:05:00.000Z");

  getListMock.mockImplementation((...args: Array<any>) => {
    const modelType: unknown = args[0]?.modelType;

    if (modelType === IncidentEpisodeMember) {
      return Promise.resolve({
        data: [membership],
        count: 1,
        skip: 0,
        limit: 1,
      });
    }

    if (modelType === Incident) {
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
  createMock.mockReset();
  createMock.mockResolvedValue({} as never);
  loggerErrorMock.mockReset();
  changeStateProps.current = null;
  changeStateHistory.length = 0;
  rolesProps.current = null;
  // The project's states are read through the cache (#12706): each test reads its own.
  ModelListCache.invalidateAll();

  getListMock.mockResolvedValue(emptyList() as never);
  getCommonHeadersMock.mockReturnValue({} as never);

  const path: string = `/dashboard/${PROJECT_ID}/incidents/episodes/${EPISODE_ID}`;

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

describe("Incident Episode detail page: severity (issue #3374)", () => {
  test("renders the page when the episode has no severity at all", async () => {
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    expect(screen.getByText("Episode Severity")).toBeInTheDocument();
    expectEmptyField("Episode Severity");
    expectNoCrash();
  });

  test("renders the page when the severity relation is explicitly null", async () => {
    getItemMock.mockResolvedValue(
      Object.assign(
        buildEpisode({ state: buildState("Created", new Color("#4b5563")) }),
        { incidentSeverity: null },
      ) as never,
    );

    render(<IncidentEpisodeView {...pageProps} />);

    await waitFor((): void => {
      expect(screen.getByText("Episode Severity")).toBeInTheDocument();
    });

    expectEmptyField("Episode Severity");
    expectNoCrash();
  });

  test("still renders the rest of the episode when severity is missing", async () => {
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    expect(fieldValue("Episode Number")).toContain("#7");
    expect(fieldValue("Incident Count")).toEqual("0");
    /*
     * No createdByUser on an API-created episode: who opened it is said once,
     * under when, in the stat bar's Declared tile - not as a details row.
     */
    expect(screen.queryByText("Created By")).toBeNull();
    expect(statCellText("Declared")).toContain("Automatically");
    // An episode with no grouping rule is a manual one, not a crash.
    expect(fieldValue("Grouping Rule")).toEqual("Manual Episode");
    // The ID is no longer a field of the card: it is the card's ID line.
    expect(screen.queryByText("Episode ID")).toBeNull();
    expect(screen.getByTestId("detail-id-value")).toHaveTextContent(EPISODE_ID);
    expectNoCrash();
  });

  test("a manual episode whose creator is not on record says nothing under Declared, not Automatically", async () => {
    await renderPage({
      state: buildState("Created", new Color("#4b5563")),
      isManuallyCreated: true,
    });

    expect(fieldValue("Episode Number")).toContain("#7");
    expect(statCellText("Declared")).toContain("Declared");
    expect(statCellText("Declared")).not.toContain("Automatically");
    expect(statCellText("Declared")).not.toContain("By ");
    expectNoCrash();
  });

  test("renders the severity pill when the episode has one", async () => {
    await renderPage({
      severity: buildSeverity("Critical", new Color("#ef4444")),
      state: buildState("Created", new Color("#4b5563")),
    });

    const pill: HTMLElement = pillFor("Episode Severity");

    expect(pill.textContent).toContain("Critical");
    expect(pillColor(pill)).toEqual("rgb(239, 68, 68)");
    expectNoCrash();
  });

  test("falls back to Unknown when the severity has no name", async () => {
    await renderPage({
      severity: buildSeverity(null, new Color("#ef4444")),
      state: buildState("Created", new Color("#4b5563")),
    });

    expect(pillFor("Episode Severity").textContent).toContain("Unknown");
    expectNoCrash();
  });

  test("renders a severity with no color instead of crashing", async () => {
    await renderPage({
      severity: buildSeverity("Critical", null),
      state: buildState("Created", new Color("#4b5563")),
    });

    const pill: HTMLElement = pillFor("Episode Severity");

    expect(pill.textContent).toContain("Critical");
    // Black is the declared fallback in the page.
    expect(pillColor(pill)).toEqual("rgb(0, 0, 0)");
    expectNoCrash();
  });
});

describe("Incident Episode detail page: current state", () => {
  test("renders a placeholder when the state relation is absent", async () => {
    await renderPage({
      severity: buildSeverity("Critical", new Color("#ef4444")),
    });

    expect(screen.getByText("Current State")).toBeInTheDocument();
    expectEmptyField("Current State");
    expectNoCrash();
  });

  test("renders the state pill when the episode has one", async () => {
    await renderPage({
      severity: buildSeverity("Critical", new Color("#ef4444")),
      state: buildState("Acknowledged", new Color("#f59e0b")),
    });

    const pill: HTMLElement = pillFor("Current State");

    expect(pill.textContent).toContain("Acknowledged");
    expect(pillColor(pill)).toEqual("rgb(245, 158, 11)");
    expectNoCrash();
  });

  test("falls back to Unknown when the state has no name", async () => {
    await renderPage({
      severity: buildSeverity("Critical", new Color("#ef4444")),
      state: buildState(null, new Color("#f59e0b")),
    });

    expect(pillFor("Current State").textContent).toContain("Unknown");
    expectNoCrash();
  });

  test("renders a state with no color instead of crashing", async () => {
    await renderPage({
      severity: buildSeverity("Critical", new Color("#ef4444")),
      state: buildState("Created", null),
    });

    expect(pillColor(pillFor("Current State"))).toEqual("rgb(0, 0, 0)");
    expectNoCrash();
  });
});

describe("Incident Episode detail page: both relations missing", () => {
  test("renders both placeholders when state and severity are absent", async () => {
    await renderPage({});

    expectEmptyField("Episode Severity");
    expectEmptyField("Current State");
    expect(fieldValue("Episode Number")).toContain("#7");
    expectNoCrash();
  });
});

describe("Incident Episode overview: details column", () => {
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
      "Current State",
      "Episode Severity",
      "Incident Count",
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
    expect(screen.queryByText("Last Incident Added At")).toBeNull();
    // The number is plain text now, not a hand-rolled SVG chip.
    const numberRow: HTMLElement | null | undefined = screen
      .getByText("Episode Number")
      .closest("div.space-y-1")?.parentElement;

    expect(numberRow?.querySelector("svg")).toBeNull();
  });
  /*
   * The details card sits in a ~300px column. Its old side-by-side header put
   * "Edit Incident Episode" beside the title and squeezed the title and description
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
    expect(screen.queryByText("Edit Incident Episode")).toBeNull();
    expect(
      screen.queryByText("Here are more details for this episode."),
    ).toBeNull();
    // The roles card shares the column and stacks the same way.
    expect(rolesProps.current?.["headerLayout"]).toBe("stacked");
    expectNoCrash();
  });
});

describe("Incident Episode overview: loading and layout", () => {
  test("shows the overview skeleton and fires every page request at once", async () => {
    getListMock.mockReturnValue(new Promise<never>(() => {}) as never);
    getItemMock.mockReturnValue(new Promise<never>(() => {}) as never);

    render(<IncidentEpisodeView {...pageProps} />);

    const status: HTMLElement = screen.getByRole("status");

    expect(status).toHaveTextContent("Loading episode");
    expect(
      screen
        .getByTestId("event-overview-skeleton-stats")
        .querySelectorAll(".bg-white"),
    ).toHaveLength(4);

    // Nothing below the skeleton mounts (and fetches) until the page is ready.
    expect(screen.queryByText("Episode Severity")).toBeNull();
    expect(changeStateProps.current).toBeNull();

    /*
     * All four requests are in flight together rather than one after another.
     * The first member's snapshot starts with the episode's membership; its
     * incident read follows that one.
     */
    expect(listCallsFor(IncidentEpisodeMember)).toHaveLength(1);
    expect(listCallsFor(Incident)).toHaveLength(0);
    expect(listCallsFor(IncidentEpisodeStateTimeline)).toHaveLength(1);
    expect(listCallsFor(IncidentState)).toHaveLength(1);
    expect(getItemMock).toHaveBeenCalledTimes(1);
  });

  test("reads the first member's telemetry snapshot by the membership, earliest declared", async () => {
    serveMember("First member");

    await renderPage({});

    await waitFor((): void => {
      expect(
        listCallsFor(Incident).find((call: Array<any>): boolean => {
          return call[0].limit === 1;
        }),
      ).toBeDefined();
    });

    const membershipCall: Array<any> = listCallsFor(IncidentEpisodeMember)[0]!;

    expect(membershipCall[0].query.incidentEpisodeId.toString()).toBe(
      EPISODE_ID,
    );
    expect(membershipCall[0].select).toEqual({ incidentId: true });

    const firstMemberCall: Array<any> = listCallsFor(Incident).find(
      (call: Array<any>): boolean => {
        return call[0].limit === 1;
      },
    )!;

    /*
     * By id, from the membership: the incident's own incidentEpisodeId names only the
     * latest episode it is in.
     */
    expect(Object.keys(firstMemberCall[0].query)).toEqual(["_id"]);
    expect(firstMemberCall[0].query._id).toBeInstanceOf(Includes);
    expect(firstMemberCall[0].query._id.values).toEqual([MEMBER_ID]);
    expect(firstMemberCall[0].select).toEqual({
      _id: true,
      telemetryQuery: true,
      seriesLabels: true,
      declaredAt: true,
    });
    expect(firstMemberCall[0].sort).toEqual({
      declaredAt: SortOrder.Ascending,
    });
  });

  test("a membership the reader may not read leaves out only the snapshot", async () => {
    getListMock.mockImplementation((...args: Array<any>) => {
      if (args[0]?.modelType === IncidentEpisodeMember) {
        return Promise.reject(new Error("No permission to read memberships"));
      }

      return Promise.resolve(emptyList());
    });

    // The page loads: the details card only renders on a loaded page.
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    expect(
      screen.getByRole("group", { name: "Episode timing" }),
    ).toBeInTheDocument();
    expect(screen.queryByText(/Couldn't refresh episode timings/)).toBeNull();
    expect(listCallsFor(Incident)).toHaveLength(0);

    // The member card, which cannot do without it, says why.
    await waitFor((): void => {
      expect(
        screen.getByText("No permission to read memberships"),
      ).toBeInTheDocument();
    });
    expectNoCrash();
  });

  test("renders the header, a four-cell stat bar and the member list", async () => {
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    expect(changeStateProps.current?.["episodeId"].toString()).toBe(EPISODE_ID);

    const statBar: HTMLElement = screen.getByRole("group", {
      name: "Episode timing",
    });

    expect(within(statBar).getByText("Declared")).toBeInTheDocument();
    expect(within(statBar).getByText("Acknowledged in")).toBeInTheDocument();
    expect(within(statBar).getByText("Resolved in")).toBeInTheDocument();
    expect(within(statBar).getByText("Incidents")).toBeInTheDocument();
    // How long it has lasted is the header's: no tile says it again.
    expect(within(statBar).queryByText("Duration")).toBeNull();
    expect(
      Array.from(statBar.children).map((cell: Element): string => {
        return cell.firstElementChild?.textContent || "";
      }),
    ).toEqual(["Declared", "Acknowledged in", "Resolved in", "Incidents"]);
    expect(statValue("Incidents")).toBe("0");

    await waitFor((): void => {
      expect(
        screen.getByText("No incidents in this episode yet"),
      ).toBeInTheDocument();
    });

    // The page's snapshot and the member card each read the membership.
    expect(listCallsFor(IncidentEpisodeMember)).toHaveLength(2);

    for (const call of listCallsFor(IncidentEpisodeMember)) {
      expect(call[0].query.incidentEpisodeId.toString()).toBe(EPISODE_ID);
    }

    // No members, so no incidents to read.
    expect(listCallsFor(Incident)).toHaveLength(0);
    expectNoCrash();
  });

  test("the member list shows the newest members by the membership", async () => {
    serveMember("Grouped incident");

    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    await screen.findByRole("link", { name: "Grouped incident" });

    const memberCall: Array<any> = listCallsFor(Incident).find(
      (call: Array<any>): boolean => {
        return call[0].limit === 8;
      },
    )!;

    expect(Object.keys(memberCall[0].query)).toEqual(["_id"]);
    expect(memberCall[0].query._id.values).toEqual([MEMBER_ID]);
    expect(memberCall[0].sort).toEqual({ declaredAt: SortOrder.Descending });
    expect(screen.getByTestId("episode-members-count")).toHaveTextContent(
      "1 incident",
    );
    expectNoCrash();
  });

  test("measures the stat bar from declaredAt with the project's state names", async () => {
    const declaredAt: Date = new Date("2026-09-14T18:00:00.000Z");

    const ackState: IncidentState = new IncidentState();
    ackState.id = new ObjectID(ACK_STATE_ID);
    ackState.name = "Triaged";
    ackState.isAcknowledgedState = true;

    const resolvedState: IncidentState = new IncidentState();
    resolvedState.id = new ObjectID(RESOLVED_STATE_ID);
    resolvedState.name = "Fixed";
    resolvedState.isResolvedState = true;

    const ackTimeline: IncidentEpisodeStateTimeline =
      new IncidentEpisodeStateTimeline();
    ackTimeline.incidentStateId = new ObjectID(ACK_STATE_ID);
    // Written long after creation, so a first-timeline start would be wrong.
    ackTimeline.startsAt = new Date(declaredAt.getTime() + 42 * 60 * 1000);

    const resolvedTimeline: IncidentEpisodeStateTimeline =
      new IncidentEpisodeStateTimeline();
    resolvedTimeline.incidentStateId = new ObjectID(RESOLVED_STATE_ID);
    resolvedTimeline.startsAt = new Date(
      declaredAt.getTime() + 125 * 60 * 1000,
    );

    getListMock.mockImplementation((...args: Array<any>) => {
      const modelType: unknown = args[0]?.modelType;

      if (modelType === IncidentState) {
        return Promise.resolve({
          data: [ackState, resolvedState],
          count: 2,
          skip: 0,
          limit: 2,
        });
      }

      if (modelType === IncidentEpisodeStateTimeline) {
        return Promise.resolve({
          data: [resolvedTimeline, ackTimeline],
          count: 2,
          skip: 0,
          limit: 2,
        });
      }

      return Promise.resolve(emptyList());
    });

    const episode: IncidentEpisode = buildEpisode({});
    episode.declaredAt = declaredAt;
    episode.createdAt = new Date(declaredAt.getTime() - 3 * 24 * 3600 * 1000);
    episode.incidentCount = 3;

    getItemMock.mockResolvedValue(episode as never);

    render(<IncidentEpisodeView {...pageProps} />);

    await waitFor((): void => {
      expect(screen.getByText("Triaged in")).toBeInTheDocument();
    });

    expect(statValue("Triaged in")).toBe("42\u00A0minutes");
    expect(statValue("Fixed in")).toBe("2\u00A0hours, 5\u00A0minutes");
    // Started when it was declared, not when the row was created.
    expect(statValue("Declared")).toBe(getEventStartTileText(declaredAt));
    expect(statValue("Incidents")).toBe("3");
  });

  test("a state change refreshes the page in place instead of unmounting it", async () => {
    serveMember("Member before the change");

    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    await screen.findByRole("link", { name: "Member before the change" });

    const timelineCallsBefore: number = listCallsFor(
      IncidentEpisodeStateTimeline,
    ).length;
    const memberCallsBefore: number = listCallsFor(Incident).filter(
      (call: Array<any>): boolean => {
        return call[0].limit === 8;
      },
    ).length;
    const detailFetchesBefore: number = getItemMock.mock.calls.length;

    let pending: Promise<void> | undefined;

    act(() => {
      pending = changeStateProps.current!["onActionComplete"]();
    });

    // No skeleton, no loader: the stat bar and header stay on screen.
    expect(screen.queryByText("Loading episode")).toBeNull();
    expect(
      screen.getByRole("group", { name: "Episode timing" }),
    ).toBeInTheDocument();

    await act(async () => {
      await pending;
    });

    await waitFor((): void => {
      expect(listCallsFor(IncidentEpisodeStateTimeline).length).toBe(
        timelineCallsBefore + 1,
      );
      // The member list reloads too: member states moved with the episode.
      expect(
        listCallsFor(Incident).filter((call: Array<any>): boolean => {
          return call[0].limit === 8;
        }).length,
      ).toBe(memberCallsBefore + 1);
      // Page timing getItem plus the details card reload.
      expect(getItemMock.mock.calls.length).toBeGreaterThanOrEqual(
        detailFetchesBefore + 2,
      );
    });

    expect(screen.getByText("Episode Severity")).toBeInTheDocument();
    expectNoCrash();
  });

  test("a failed first load offers a retry that recovers", async () => {
    getItemMock.mockResolvedValue(buildEpisode({}) as never);
    failNextRead(IncidentEpisodeStateTimeline, "Episode service down");

    render(<IncidentEpisodeView {...pageProps} />);

    await waitFor((): void => {
      expect(screen.getByText("Episode service down")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId("refresh-button"));

    await waitFor((): void => {
      expect(screen.getByText("Episode Severity")).toBeInTheDocument();
    });

    expect(screen.queryByText("Episode service down")).toBeNull();
  });

  test("a failed refresh keeps the page and says so inline", async () => {
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    failNextRead(IncidentEpisodeStateTimeline, "Timeline unavailable");

    await act(async () => {
      await changeStateProps.current!["onActionComplete"]();
    });

    await waitFor((): void => {
      expect(screen.getByRole("alert")).toHaveTextContent(
        "Couldn't refresh episode timings: Timeline unavailable",
      );
    });

    expect(
      screen.getByRole("group", { name: "Episode timing" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Episode Severity")).toBeInTheDocument();
  });
});

/*
 * #12706: the page reads the project's states once, through the cache, and
 * hands them and the timeline to its header, which then reads neither
 * (EpisodeHeaderHandedItsStates) - as an incident's page does (#12443).
 */
describe("Incident Episode overview: the project's states, read once", () => {
  // The project's states, and the episode's timeline through them.
  const serveStates: () => {
    states: Array<IncidentState>;
    timeline: Array<IncidentEpisodeStateTimeline>;
  } = (): {
    states: Array<IncidentState>;
    timeline: Array<IncidentEpisodeStateTimeline>;
  } => {
    const ackState: IncidentState = new IncidentState();
    ackState.id = new ObjectID(ACK_STATE_ID);
    ackState.name = "Acknowledged";
    ackState.isAcknowledgedState = true;

    const resolvedState: IncidentState = new IncidentState();
    resolvedState.id = new ObjectID(RESOLVED_STATE_ID);
    resolvedState.name = "Resolved";
    resolvedState.isResolvedState = true;

    const ackTimeline: IncidentEpisodeStateTimeline =
      new IncidentEpisodeStateTimeline();
    ackTimeline.incidentStateId = new ObjectID(ACK_STATE_ID);
    ackTimeline.startsAt = new Date("2026-01-01T00:10:00.000Z");

    const states: Array<IncidentState> = [ackState, resolvedState];
    const timeline: Array<IncidentEpisodeStateTimeline> = [ackTimeline];

    getListMock.mockImplementation((...args: Array<any>) => {
      const modelType: unknown = args[0]?.modelType;

      if (modelType === IncidentState) {
        return Promise.resolve({
          data: states,
          count: states.length,
          skip: 0,
          limit: states.length,
        });
      }

      if (modelType === IncidentEpisodeStateTimeline) {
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
      states: Array<IncidentState>;
      timeline: Array<IncidentEpisodeStateTimeline>;
    } = serveStates();

    await renderPage({});

    await waitFor((): void => {
      expect(changeStateProps.current).not.toBeNull();
    });

    expect(listCallsFor(IncidentState)).toHaveLength(1);
    expect(listCallsFor(IncidentEpisodeStateTimeline)).toHaveLength(1);

    // As an incident's page reads them: the project's, every flag, archived too.
    const request: Record<string, any> = listCallsFor(IncidentState)[0]![0];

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
      states: Array<IncidentState>;
      timeline: Array<IncidentEpisodeStateTimeline>;
    } = serveStates();

    await renderPage({});

    await waitFor((): void => {
      expect(changeStateProps.current).not.toBeNull();
    });

    await act(async () => {
      await changeStateProps.current!["onActionComplete"]();
    });

    expect(listCallsFor(IncidentEpisodeStateTimeline)).toHaveLength(2);
    expect(listCallsFor(IncidentState)).toHaveLength(1);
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

    expect(listCallsFor(IncidentState)).toHaveLength(1);
    // Its timeline is its own: read each time.
    expect(listCallsFor(IncidentEpisodeStateTimeline)).toHaveLength(2);
  });

  test("a change on the Incident States settings page drops them: the next open reads them", async () => {
    serveStates();

    await renderPage({});
    cleanup();

    // What IncidentState's settings page does once it changes one.
    ModelListCache.invalidate(IncidentState);

    await renderPage({});

    await waitFor((): void => {
      expect(listCallsFor(IncidentState)).toHaveLength(2);
    });
  });
});

describe("Incident Episode overview: who runs it, and what happened", () => {
  const commanderReport: (holder: string | null) => EventRolesSnapshot = (
    holder: string | null,
  ): EventRolesSnapshot => {
    return {
      roles: [
        {
          id: "88888888-8888-4888-8888-888888888881",
          name: "Incident Commander",
          isPrimaryRole: true,
          icon: IconProp.ShieldCheck,
        },
      ],
      members: holder
        ? [
            {
              roleId: "88888888-8888-4888-8888-888888888881",
              userId: "99999999-9999-4999-8999-999999999991",
              name: holder,
              hasProfilePicture: false,
            },
          ]
        : [],
    };
  };

  const peopleFactLabels: () => Array<string> = (): Array<string> => {
    return (
      (changeStateProps.current?.["peopleFacts"] as
        | Array<EventStatusFact>
        | undefined) || []
    ).map((fact: EventStatusFact): string => {
      return fact.label;
    });
  };

  beforeEach((): void => {
    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID(PROJECT_ID));
  });

  test("names the commander from its roles card, then its owners, teams first", async () => {
    const ownerTeam: IncidentEpisodeOwnerTeam = new IncidentEpisodeOwnerTeam();
    const team: Team = new Team();
    team._id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
    team.name = "Checkout SRE";
    ownerTeam.team = team;

    const ownerUser: IncidentEpisodeOwnerUser = new IncidentEpisodeOwnerUser();
    const user: User = new User();
    user._id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
    user.name = new Name("Sam Rivera");
    ownerUser.user = user;

    getListMock.mockImplementation((...args: Array<any>) => {
      const modelType: unknown = args[0]?.modelType;

      if (modelType === IncidentEpisodeOwnerUser) {
        return Promise.resolve({
          data: [ownerUser],
          count: 1,
          skip: 0,
          limit: 1,
        });
      }

      if (modelType === IncidentEpisodeOwnerTeam) {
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

    // The episode's own owner tables, for this episode.
    await waitFor((): void => {
      expect(peopleFactLabels()).toEqual(["Owners"]);
    });

    const ownerReads: Array<Array<any>> = getListMock.mock.calls.filter(
      (call: Array<any>): boolean => {
        return (
          call[0]?.modelType === IncidentEpisodeOwnerUser ||
          call[0]?.modelType === IncidentEpisodeOwnerTeam
        );
      },
    );

    expect(ownerReads).toHaveLength(2);

    for (const call of ownerReads) {
      expect(call[0].query.incidentEpisodeId.toString()).toBe(EPISODE_ID);
    }

    /*
     * The roles card reports who holds what; nothing takes the reader to it
     * any more (the header's Assign gives the role where it is), and it
     * reads its roles again when the header gave one.
     */
    expect(rolesProps.current?.["id"]).toBeUndefined();
    expect(rolesProps.current?.["assignRequest"]).toBeUndefined();
    expect(rolesProps.current?.["refreshToken"]).toBe(0);

    act((): void => {
      rolesProps.current!["onRolesLoaded"](
        EPISODE_ID,
        commanderReport("Maya Chen"),
      );
    });

    expect(peopleFactLabels()).toEqual(["Incident Commander", "Owners"]);

    const owners: EventStatusFact = (
      changeStateProps.current!["peopleFacts"] as Array<EventStatusFact>
    )[1]!;
    // An open episode's owners end with the place to add more: a link.
    const rendered: ReturnType<typeof render> = render(
      <MemoryRouter>{owners.value}</MemoryRouter>,
    );

    expect(
      within(rendered.container)
        .getAllByTestId("event-person-name")
        .map((element: HTMLElement): string => {
          return element.textContent || "";
        }),
    ).toEqual(["Checkout SRE", "Sam Rivera"]);
    expectNoCrash();
  });

  test("an open episode with nobody in command offers Assign, which gives the role right there and names the person at once", async () => {
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    act((): void => {
      rolesProps.current!["onRolesLoaded"](EPISODE_ID, commanderReport(null));
    });

    const commander: EventStatusFact = (
      changeStateProps.current!["peopleFacts"] as Array<EventStatusFact>
    )[0]!;

    expect(commander.label).toBe("Incident Commander");

    const rendered: ReturnType<typeof render> = render(<>{commander.value}</>);
    const assign: HTMLElement = within(rendered.container).getByRole("button", {
      name: "Assign Incident Commander",
    });

    // The empty place and Assign say it: no "Not assigned" beside them.
    expect(within(rendered.container).queryByText("Not assigned")).toBeNull();
    // It opens a list right where it is, not the roles card.
    expect(assign).toHaveAttribute("aria-haspopup", "dialog");
    rendered.unmount();

    const onAssign: (person: PeoplePickerOption) => Promise<void> = (
      (commander.value as React.ReactElement).props as {
        onAssign: (person: PeoplePickerOption) => Promise<void>;
      }
    ).onAssign;

    await act(async () => {
      await onAssign({
        kind: PeoplePickerKind.User,
        id: "99999999-9999-4999-8999-999999999992",
        name: "Jordan Patel",
        description: "jordan.patel@acme-commerce.example",
      });
    });

    // The episode's role row: the episode, the project, the person, the role.
    expect(createMock).toHaveBeenCalledTimes(1);

    const request: { model: Record<string, unknown>; modelType: unknown } =
      createMock.mock.calls[0]![0] as {
        model: Record<string, unknown>;
        modelType: unknown;
      };

    expect(request.modelType).toBe(IncidentEpisodeRoleMember);
    expect(String(request.model["incidentEpisodeId"])).toBe(EPISODE_ID);
    expect(String(request.model["projectId"])).toBe(PROJECT_ID);
    expect(String(request.model["userId"])).toBe(
      "99999999-9999-4999-8999-999999999992",
    );
    expect(String(request.model["incidentRoleId"])).toBe(
      "88888888-8888-4888-8888-888888888881",
    );

    // Named at once, before the roles card has read again...
    const named: EventStatusFact = (
      changeStateProps.current!["peopleFacts"] as Array<EventStatusFact>
    )[0]!;
    const namedView: ReturnType<typeof render> = render(<>{named.value}</>);

    expect(
      within(namedView.container)
        .getAllByTestId("event-person-name")
        .map((element: HTMLElement): string => {
          return element.textContent || "";
        }),
    ).toEqual(["Jordan Patel"]);
    namedView.unmount();
    // ...which it is told to do.
    expect(rolesProps.current!["refreshToken"]).toBe(1);
  });

  test("a refused Assign leaves the commander as it was, and the roles card unread", async () => {
    createMock.mockRejectedValue(new Error("This user already has this role."));
    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    act((): void => {
      rolesProps.current!["onRolesLoaded"](EPISODE_ID, commanderReport(null));
    });

    const onAssign: (person: PeoplePickerOption) => Promise<void> = (
      (
        (changeStateProps.current!["peopleFacts"] as Array<EventStatusFact>)[0]!
          .value as React.ReactElement
      ).props as {
        onAssign: (person: PeoplePickerOption) => Promise<void>;
      }
    ).onAssign;

    let refusal: unknown = null;

    await act(async () => {
      try {
        await onAssign({
          kind: PeoplePickerKind.User,
          id: "99999999-9999-4999-8999-999999999992",
          name: "Jordan Patel",
        });
      } catch (err) {
        refusal = err;
      }
    });

    // The list under Assign says why (EventPeopleFacts.test.tsx).
    expect(String(refusal)).toContain("This user already has this role.");
    expect(rolesProps.current!["refreshToken"]).toBe(0);
    expect(
      (
        (
          (
            changeStateProps.current!["peopleFacts"] as Array<EventStatusFact>
          )[0]!.value as React.ReactElement
        ).props as { members: Array<unknown> }
      ).members,
    ).toEqual([]);
  });

  test("a reader who may not give a role is offered no Assign: the header says Not assigned", async () => {
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.IncidentViewer]);

    await renderPage({ state: buildState("Created", new Color("#4b5563")) });

    act((): void => {
      rolesProps.current!["onRolesLoaded"](EPISODE_ID, commanderReport(null));
    });

    const commander: EventStatusFact = (
      changeStateProps.current!["peopleFacts"] as Array<EventStatusFact>
    )[0]!;
    const rendered: ReturnType<typeof render> = render(<>{commander.value}</>);

    expect(rendered.container).toHaveTextContent(/^Not assigned$/);
    expect(within(rendered.container).queryByRole("button")).toBeNull();
  });

  test("what happened leads the page, with the episode's own description and root cause", async () => {
    const episode: IncidentEpisode = buildEpisode({
      state: buildState("Created", new Color("#4b5563")),
    });
    episode.description = "Four checkout incidents within 30 minutes.";
    episode.rootCause = "The orders-db pool was exhausted.";
    getItemMock.mockResolvedValue(episode as never);

    render(<IncidentEpisodeView {...pageProps} />);

    const card: HTMLElement = await screen.findByTestId("what-happened");

    await waitFor((): void => {
      expect(card).toHaveTextContent(
        "Four checkout incidents within 30 minutes.",
      );
      expect(card).toHaveTextContent("The orders-db pool was exhausted.");
    });

    // Before the incidents it holds.
    const members: HTMLElement = await screen.findByText(
      "Incidents in this episode",
    );

    expect(
      card.compareDocumentPosition(members) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // The page's one read of the episode asked for them.
    const select: Record<string, unknown> = getItemMock.mock.calls
      .map((call: Array<any>) => {
        return call[0]?.select as Record<string, unknown>;
      })
      .find((value: Record<string, unknown> | undefined) => {
        return Boolean(value && "incidentCount" in value);
      })!;

    expect(select).toEqual(
      expect.objectContaining({
        description: true,
        rootCause: true,
        createdByUser: { name: true, email: true },
        isManuallyCreated: true,
      }),
    );
    expectNoCrash();
  });
});

describe("Incident Episode overview: moving to another episode on the same route", () => {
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
    const path: string = `/dashboard/${PROJECT_ID}/incidents/episodes/${episodeId}`;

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

  type ServeEpisodesFunction = (
    otherPageRead: Promise<IncidentEpisode>,
  ) => void;

  const serveEpisodes: ServeEpisodesFunction = (
    otherPageRead: Promise<IncidentEpisode>,
  ): void => {
    getItemMock.mockImplementation((...args: Array<any>) => {
      const request: Record<string, any> = args[0];

      if (request["id"]?.toString() === OTHER_EPISODE_ID && isPageRead(args)) {
        return otherPageRead;
      }

      const episode: IncidentEpisode = buildEpisode({
        state: buildState("Created", new Color("#4b5563")),
      });

      if (request["id"]?.toString() === OTHER_EPISODE_ID) {
        episode.id = new ObjectID(OTHER_EPISODE_ID);
        episode.incidentCount = 5;
      }

      return Promise.resolve(episode);
    });
  };

  test("shows the skeleton first and renders nothing for the new id before its numbers land", async () => {
    let resolveOther: (episode: IncidentEpisode) => void = (): void => {};
    const otherPageRead: Promise<IncidentEpisode> =
      new Promise<IncidentEpisode>(
        (resolve: (episode: IncidentEpisode) => void) => {
          resolveOther = resolve;
        },
      );

    serveEpisodes(otherPageRead);

    const view: ReturnType<typeof render> = render(
      <IncidentEpisodeView {...pageProps} />,
    );

    await waitFor((): void => {
      expect(screen.getByText("Episode Severity")).toBeInTheDocument();
    });

    const headerRendersBefore: number = changeStateHistory.length;

    navigateTo(OTHER_EPISODE_ID);
    view.rerender(<IncidentEpisodeView {...pageProps} />);

    expect(screen.getByRole("status")).toHaveTextContent("Loading episode");
    expect(screen.queryByText("Episode Severity")).toBeNull();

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

    const otherEpisode: IncidentEpisode = buildEpisode({});
    otherEpisode.id = new ObjectID(OTHER_EPISODE_ID);
    otherEpisode.incidentCount = 5;

    await act(async () => {
      resolveOther(otherEpisode);
    });

    await waitFor((): void => {
      expect(statValue("Incidents")).toBe("5");
    });

    expect(changeStateProps.current?.["episodeId"].toString()).toBe(
      OTHER_EPISODE_ID,
    );

    await waitFor((): void => {
      expect(screen.getByText("Episode Severity")).toBeInTheDocument();
    });

    // The details card mounted once for the new episode: one read, not two.
    expect(
      readsFor(OTHER_EPISODE_ID, (call: Array<any>): boolean => {
        return !isPageRead(call);
      }),
    ).toBe(1);
    expectNoCrash();
  });

  test("an action on the previous episode that finishes after the switch cannot cancel the next one's load", async () => {
    let resolveOther: (episode: IncidentEpisode) => void = (): void => {};
    const otherPageRead: Promise<IncidentEpisode> =
      new Promise<IncidentEpisode>(
        (resolve: (episode: IncidentEpisode) => void) => {
          resolveOther = resolve;
        },
      );

    serveEpisodes(otherPageRead);

    const view: ReturnType<typeof render> = render(
      <IncidentEpisodeView {...pageProps} />,
    );

    await waitFor((): void => {
      expect(screen.getByText("Episode Severity")).toBeInTheDocument();
    });

    // Handed to the previous episode's header, which can still call it.
    const previousOnActionComplete: () => Promise<void> =
      changeStateProps.current!["onActionComplete"];

    navigateTo(OTHER_EPISODE_ID);
    view.rerender(<IncidentEpisodeView {...pageProps} />);

    await waitFor((): void => {
      expect(readsFor(OTHER_EPISODE_ID, isPageRead)).toBe(1);
    });

    const timelineReadsBefore: number = listCallsFor(
      IncidentEpisodeStateTimeline,
    ).length;
    const previousPageReadsBefore: number = readsFor(EPISODE_ID, isPageRead);

    await act(async () => {
      await previousOnActionComplete();
    });

    // Nothing was read again for the episode the reader already left.
    expect(listCallsFor(IncidentEpisodeStateTimeline).length).toBe(
      timelineReadsBefore,
    );
    expect(readsFor(EPISODE_ID, isPageRead)).toBe(previousPageReadsBefore);

    const otherEpisode: IncidentEpisode = buildEpisode({});
    otherEpisode.id = new ObjectID(OTHER_EPISODE_ID);
    otherEpisode.incidentCount = 5;

    await act(async () => {
      resolveOther(otherEpisode);
    });

    await waitFor((): void => {
      expect(statValue("Incidents")).toBe("5");
    });
  });
});
