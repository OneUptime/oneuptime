// UX rule: Docs/ux/README.md#the-top-bar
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
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import { ProductUsage } from "../../../Types/Product/ProductUsage";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import Project from "../../../Models/DatabaseModels/Project";
import Navigation from "../../../UI/Utils/Navigation";
import DashboardHeader from "../../../../App/FeatureSet/Dashboard/src/Components/Header/Header";
import {
  HEADER_COUNT_REFRESH_INTERVAL_IN_MS,
  HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Header/HeaderLiveCounts";
import ProjectProducts from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";

/*
 * THE BELL TELLS WHAT WAITS FOR ITS READER FROM WHAT WAITS FOR OTHERS
 * (#16253, #16262).
 *
 * It counts what nobody has acknowledged, in every project the person
 * belongs to, and says so. Its red number is how many of those wait for the
 * reader; what waits for others alone is listed under it, quietly, and marks
 * the bell with a dot at most. Each line opens its list on exactly what it
 * counted. A change reads what changed again, in one request.
 *
 * The real header and bell are drawn; the header's reads are answered here,
 * and a test announces a live change by calling what the header handed the
 * connection.
 */

const getMock: MockFunction = getJestMockFunction();
const postMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();

const OPEN_PROJECT: string = "16262000-0000-4000-8000-00000000000a";
const OTHER_PROJECT: string = "16262000-0000-4000-8000-00000000000b";

interface Listener {
  modelName: string;
  eventType: ModelEventType;
  tenantId: string;
  callback: () => void;
  isStopped: boolean;
}

const listeners: Array<Listener> = [];

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Header/useNotificationSetupNudge",
  () => {
    return {
      __esModule: true,
      default: () => {
        return { reason: null, hide: () => {} };
      },
    };
  },
);

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>) => {
        return getMock(...args);
      },
      post: (...args: Array<unknown>) => {
        return postMock(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return (err as { message?: string } | undefined)?.message || "";
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      count: (...args: Array<unknown>) => {
        return countMock(...args);
      },
      getCommonHeaders: () => {
        return { tenantid: "16262000-0000-4000-8000-00000000000a" };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID("16262000-0000-4000-8000-00000000000a");
      },
    },
  };
});

jest.mock("../../../UI/Utils/Realtime", () => {
  return {
    __esModule: true,
    default: {
      listenToModelEvent: (
        options: {
          eventType: ModelEventType;
          modelType: { new (): { tableName?: string | null } };
          tenantId: ObjectID;
        },
        callback: () => void,
      ) => {
        const listener: Listener = {
          modelName: new options.modelType().tableName || "",
          eventType: options.eventType,
          tenantId: options.tenantId.toString(),
          callback: callback,
          isStopped: false,
        };

        listeners.push(listener);

        return () => {
          listener.isStopped = true;
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      getUserId: () => {
        return new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Header/ProjectPicker",
  () => {
    return () => {
      return null;
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Header/UserProfile",
  () => {
    return () => {
      return null;
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Header/Logo",
  () => {
    return () => {
      return null;
    };
  },
);

/*
 * Five incidents, two of them somebody else's and one nobody's; four alerts,
 * all somebody else's; one alert episode, nobody's.
 */
const COUNTS: JSONObject = {
  incidentsCount: 5,
  incidentsForOthersCount: 2,
  incidentsWithoutOwnerCount: 1,
  alertsCount: 4,
  alertsForOthersCount: 4,
  alertsWithoutOwnerCount: 0,
  alertEpisodesCount: 1,
  alertEpisodesForOthersCount: 0,
  alertEpisodesWithoutOwnerCount: 1,
  incidentEpisodesCount: 0,
  incidentEpisodesForOthersCount: 0,
  incidentEpisodesWithoutOwnerCount: 0,
  invitationsCount: 0,
  securityCasesCount: 0,
  securityApprovalsCount: 0,
  dataSecurityIssuesCount: 0,
  dataObservabilityIssuesCount: 0,
  unresolvedExceptionsCount: 0,
  aiInsightsCount: 0,
};

// Only what waits for others, of each kind.
const FOR_OTHERS_ONLY: JSONObject = {
  ...COUNTS,
  incidentsCount: 2,
  incidentsForOthersCount: 2,
  incidentsWithoutOwnerCount: 0,
  alertEpisodesCount: 0,
  alertEpisodesWithoutOwnerCount: 0,
};

const answer: (counts: JSONObject) => HTTPResponse<JSONObject> = (
  counts: JSONObject,
): HTTPResponse<JSONObject> => {
  return new HTTPResponse<JSONObject>(200, counts, {});
};

function project(id: string): Project {
  const result: Project = new Project();
  result.id = new ObjectID(id);
  result.name = id;
  return result;
}

function header(): ReactElement {
  const open: Project = project(OPEN_PROJECT);

  return (
    <DashboardHeader
      projects={[open, project(OTHER_PROJECT)]}
      onProjectSelected={() => {}}
      showProjectModal={false}
      onProjectModalClose={() => {}}
      selectedProject={open}
    />
  );
}

async function renderHeader(): Promise<ReturnType<typeof render>> {
  const view: ReturnType<typeof render> = render(header());
  await act(async () => {});
  return view;
}

function bell(): HTMLElement {
  return screen.getByRole("button", { name: "View notifications" });
}

// The lines under a heading of the panel, each by its words.
function linesUnder(heading: string): Array<string> {
  const section: HTMLElement | null =
    screen.queryByText(heading)?.closest<HTMLElement>("div.py-2") || null;

  return section
    ? within(section)
        .getAllByRole("button")
        .map((line: HTMLElement): string => {
          return line.textContent || "";
        })
    : [];
}

// What each request for the header's counts asked for, in turn.
function requests(): Array<JSONObject> {
  return postMock.mock.calls.map((call: Array<unknown>): JSONObject => {
    return (call[0] as { data: JSONObject }).data;
  });
}

// A record of `modelName` changed in a project: every listener there hears it.
async function changed(
  modelName: string,
  eventType: ModelEventType,
  tenantId: string,
): Promise<void> {
  await act(async () => {
    for (const listener of listeners) {
      if (
        !listener.isStopped &&
        listener.modelName === modelName &&
        listener.eventType === eventType &&
        listener.tenantId === tenantId
      ) {
        listener.callback();
      }
    }
  });
}

async function advance(ms: number): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(ms);
  });
}

function setPageVisibility(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: (): string => {
      return state;
    },
  });
  document.dispatchEvent(new Event("visibilitychange"));
}

let navigateSpy: ReturnType<typeof jest.spyOn>;

beforeEach(() => {
  jest.useFakeTimers();
  jest.clearAllMocks();
  listeners.length = 0;
  getMock.mockResolvedValue(
    answer({
      escalationRulesByUser: [],
      escalationRulesByTeam: [],
      escalationRulesBySchedule: [],
    }),
  );
  postMock.mockResolvedValue(answer(COUNTS));
  countMock.mockResolvedValue(0);
  navigateSpy = jest
    .spyOn(Navigation, "navigate")
    .mockImplementation((() => {}) as never);
});

afterEach(() => {
  cleanup();
  ProjectProducts.reset();
  setPageVisibility("visible");
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("what the bell says", () => {
  test("the reader's own first, by what they are and that nobody acknowledged them; the others' below", async () => {
    await renderHeader();
    fireEvent.click(bell());

    expect(linesUnder("Waiting for you")).toEqual([
      "3 Unacknowledged Incidents1 has no owner",
      "1 Unacknowledged Alert Episode",
    ]);
    expect(linesUnder("Waiting for others")).toEqual([
      "2 Unacknowledged Incidents",
      "4 Unacknowledged Alerts",
    ]);
  });

  test("REGRESSION #16253: the red number is the items that wait for the reader, not the kinds of them", async () => {
    await renderHeader();

    // Three incidents and one alert episode. It said 3: three kinds.
    expect(screen.getByTestId("notification-bell-count")).toHaveTextContent(
      /^4$/,
    );
    expect(bell()).toHaveAccessibleDescription("4 items are waiting for you.");
  });

  test("REGRESSION #16262: only others have something waiting: a dot, and no number", async () => {
    postMock.mockResolvedValue(answer(FOR_OTHERS_ONLY));

    await renderHeader();

    expect(screen.queryByTestId("notification-bell-count")).toBeNull();
    expect(screen.getByTestId("notification-bell-dot")).toHaveClass(
      "bg-amber-600",
    );

    fireEvent.click(bell());

    expect(screen.queryByText("Waiting for you")).toBeNull();
    expect(linesUnder("Waiting for others")).toEqual([
      "2 Unacknowledged Incidents",
      "4 Unacknowledged Alerts",
    ]);
  });

  test("everything acknowledged: no mark, and the panel says what that means", async () => {
    postMock.mockResolvedValue(answer({}));

    await renderHeader();

    expect(screen.queryByTestId("notification-bell-count")).toBeNull();
    expect(screen.queryByTestId("notification-bell-dot")).toBeNull();

    fireEvent.click(bell());

    expect(screen.getByTestId("notification-bell-empty")).toHaveTextContent(
      "No incident or alert is waiting to be acknowledged.",
    );
  });

  test("who has no owner is said where only some have none, never where the project gives no one any", async () => {
    postMock.mockResolvedValue(
      answer({
        ...COUNTS,
        incidentsForOthersCount: 0,
        incidentsWithoutOwnerCount: 5,
        alertsForOthersCount: 1,
        alertsWithoutOwnerCount: 2,
      }),
    );

    await renderHeader();
    fireEvent.click(bell());

    expect(linesUnder("Waiting for you")).toEqual([
      "5 Unacknowledged Incidents",
      "3 Unacknowledged Alerts2 have no owner",
      "1 Unacknowledged Alert Episode",
    ]);
  });

  test("from a server that cannot tell whose they are, all of them are the reader's: none goes unseen", async () => {
    postMock.mockResolvedValue(answer({ incidentsCount: 5, alertsCount: 4 }));

    await renderHeader();

    expect(screen.getByTestId("notification-bell-count")).toHaveTextContent(
      /^9$/,
    );

    fireEvent.click(bell());

    expect(linesUnder("Waiting for others")).toEqual([]);

    // Their list opens on the same: what nobody has acknowledged.
    fireEvent.click(screen.getByTestId("notification-bell-item-alerts"));

    expect((navigateSpy.mock.calls[0]![0] as Route).toString()).toBe(
      "/dashboard/active-alerts?view=not-acknowledged",
    );
  });

  test("a product switched off or hidden takes its lines away, the others' too", async () => {
    ProjectProducts.setAnswer(OPEN_PROJECT, {
      ...getEmptyProjectProductsAnswer(),
      hidden: [ProductKey.Incidents],
    });

    await renderHeader();

    // The alert episode alone.
    expect(screen.getByTestId("notification-bell-count")).toHaveTextContent(
      /^1$/,
    );

    fireEvent.click(bell());

    expect(screen.queryByText(/Unacknowledged Incident/)).toBeNull();
    expect(linesUnder("Waiting for others")).toEqual([
      "4 Unacknowledged Alerts",
    ]);
  });
});

describe("each line opens its list on what it counted", () => {
  const EVERY_LINE: JSONObject = {
    ...COUNTS,
    alertsForOthersCount: 1,
    alertEpisodesCount: 2,
    alertEpisodesForOthersCount: 1,
    incidentEpisodesCount: 2,
    incidentEpisodesForOthersCount: 1,
  };

  test.each([
    ["incidents", "active-incidents", "waiting-for-you"],
    ["alerts", "active-alerts", "waiting-for-you"],
    ["alertEpisodes", "active-alert-episodes", "waiting-for-you"],
    ["incidentEpisodes", "active-incident-episodes", "waiting-for-you"],
    ["incidentsForOthers", "active-incidents", "waiting-for-others"],
    ["alertsForOthers", "active-alerts", "waiting-for-others"],
    ["alertEpisodesForOthers", "active-alert-episodes", "waiting-for-others"],
    [
      "incidentEpisodesForOthers",
      "active-incident-episodes",
      "waiting-for-others",
    ],
  ])(
    "%s: /dashboard/%s?view=%s",
    async (line: string, page: string, view: string) => {
      postMock.mockResolvedValue(answer(EVERY_LINE));

      await renderHeader();
      fireEvent.click(bell());
      fireEvent.click(screen.getByTestId(`notification-bell-item-${line}`));

      expect(navigateSpy).toHaveBeenCalledTimes(1);
      expect((navigateSpy.mock.calls[0]![0] as Route).toString()).toBe(
        `/dashboard/${page}?view=${view}`,
      );
    },
  );
});

describe("the counts keep up, one request at a time", () => {
  test("an alert raised in another project reads the alerts again, and nothing else of the bell", async () => {
    ProjectProducts.setAnswer(OPEN_PROJECT, {
      ...getEmptyProjectProductsAnswer(),
      usage: { [ProductKey.Exceptions]: ProductUsage.InUse },
    });
    postMock.mockResolvedValueOnce(
      answer({ ...COUNTS, unresolvedExceptionsCount: 6 }),
    );

    await renderHeader();

    postMock.mockResolvedValueOnce(
      answer({
        alertsCount: 5,
        alertsForOthersCount: 4,
        alertsWithoutOwnerCount: 0,
        // The project's own counts were not asked for: none of them is news.
        unresolvedExceptionsCount: 0,
      }),
    );
    await changed("Alert", ModelEventType.Create, OTHER_PROJECT);

    expect(requests()).toHaveLength(2);
    expect(requests()[1]).toEqual({ kinds: ["alerts"] });
    expect(countMock).not.toHaveBeenCalled();
    expect(screen.getByTestId("notification-bell-count")).toHaveTextContent(
      /^5$/,
    );

    fireEvent.click(bell());

    expect(linesUnder("Waiting for you")).toEqual([
      "3 Unacknowledged Incidents1 has no owner",
      "1 Unacknowledged Alert",
      "1 Unacknowledged Alert Episode",
    ]);
    // The six exceptions the first request counted are still told.
    expect(
      screen.getByTestId("notification-bell-item-unresolvedExceptions"),
    ).toBeInTheDocument();
  });

  test("everything that changes in the next five seconds is one more request", async () => {
    await renderHeader();

    await changed("Incident", ModelEventType.Update, OPEN_PROJECT);
    expect(requests()).toHaveLength(2);

    for (let index: number = 0; index < 200; index++) {
      await changed("Alert", ModelEventType.Update, OTHER_PROJECT);
      await changed("IncidentEpisode", ModelEventType.Create, OPEN_PROJECT);
    }

    expect(requests()).toHaveLength(2);

    await advance(HEADER_COUNT_REFRESH_INTERVAL_IN_MS);

    expect(requests().slice(1)).toEqual([
      { kinds: ["incidents"] },
      { kinds: ["alerts", "incidentEpisodes"] },
    ]);
  });

  test.each([
    ["IncidentOwnerUser", ModelEventType.Create, "incidents"],
    ["IncidentOwnerTeam", ModelEventType.Delete, "incidents"],
    ["AlertOwnerUser", ModelEventType.Delete, "alerts"],
    ["AlertOwnerTeam", ModelEventType.Create, "alerts"],
  ])(
    "%s %s in the open project: whose they are is read again",
    async (modelName: string, eventType: ModelEventType, kind: string) => {
      await renderHeader();
      await changed(modelName, eventType, OPEN_PROJECT);

      expect(requests().slice(1)).toEqual([{ kinds: [kind] }]);
    },
  );

  test("the owners of the open project's records alone are heard: four tables, added and removed", async () => {
    await renderHeader();

    const owners: Array<Listener> = listeners.filter(
      (listener: Listener): boolean => {
        return listener.modelName.includes("Owner");
      },
    );

    expect(owners).toHaveLength(8);
    expect(
      owners.every((listener: Listener): boolean => {
        return (
          listener.tenantId === OPEN_PROJECT &&
          listener.eventType !== ModelEventType.Update
        );
      }),
    ).toBe(true);
  });

  test("a shift that ends is announced to nobody: every kind is read again after five minutes on screen", async () => {
    await renderHeader();

    await advance(HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS / 2);
    expect(requests()).toHaveLength(1);

    await advance(HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS);
    expect(requests().slice(1)).toEqual([
      { kinds: ["incidents", "alerts", "alertEpisodes", "incidentEpisodes"] },
    ]);
  });

  test("a page nobody looks at asks nothing, and catches up as soon as somebody does", async () => {
    await renderHeader();

    await act(async () => {
      setPageVisibility("hidden");
    });
    await advance(HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS * 6);
    expect(requests()).toHaveLength(1);

    await act(async () => {
      setPageVisibility("visible");
    });
    expect(requests()).toHaveLength(2);
  });

  test("an answer that comes late never replaces a later one's", async () => {
    let answerFirst: (
      response: HTTPResponse<JSONObject>,
    ) => void = (): void => {};

    postMock.mockReturnValueOnce(
      new Promise<HTTPResponse<JSONObject>>(
        (resolve: (response: HTTPResponse<JSONObject>) => void) => {
          answerFirst = resolve;
        },
      ),
    );

    await renderHeader();

    // Read after the first request was sent, and answered before it.
    postMock.mockResolvedValueOnce(
      answer({ incidentsCount: 7, incidentsForOthersCount: 0 }),
    );
    await changed("Incident", ModelEventType.Create, OPEN_PROJECT);
    expect(screen.getByTestId("notification-bell-count")).toHaveTextContent(
      /^7$/,
    );

    await act(async () => {
      answerFirst(answer(COUNTS));
    });

    // The incidents stay the later ones; the alert episode is news.
    expect(screen.getByTestId("notification-bell-count")).toHaveTextContent(
      /^8$/,
    );
  });

  test("a refresh the server cannot answer counts the kind by itself, and a count that fails too leaves the last known", async () => {
    await renderHeader();

    postMock.mockResolvedValue(
      new HTTPErrorResponse(503, { message: "Try again." }, {}),
    );
    countMock.mockResolvedValue(6);

    await changed("Alert", ModelEventType.Create, OPEN_PROJECT);

    // Three incidents, six alerts, one alert episode.
    expect(countMock).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("notification-bell-count")).toHaveTextContent(
      /^10$/,
    );

    countMock.mockRejectedValue(new Error("The network is gone."));
    await advance(HEADER_COUNT_REFRESH_INTERVAL_IN_MS);
    await changed("Alert", ModelEventType.Create, OPEN_PROJECT);

    expect(countMock).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("notification-bell-count")).toHaveTextContent(
      /^10$/,
    );
  });

  test("a header that has gone hears nothing and asks nothing", async () => {
    const view: ReturnType<typeof render> = await renderHeader();

    await changed("Alert", ModelEventType.Create, OPEN_PROJECT);
    await changed("Alert", ModelEventType.Create, OPEN_PROJECT);
    expect(requests()).toHaveLength(2);

    view.unmount();
    await advance(HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS * 2);

    expect(requests()).toHaveLength(2);
    expect(
      listeners.every((listener: Listener): boolean => {
        return listener.isStopped;
      }),
    ).toBe(true);
  });
});
