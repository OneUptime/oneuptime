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
} from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import { ServerProductOffReason } from "../../../Types/Product/ServerProducts";
import Project from "../../../Models/DatabaseModels/Project";
import DashboardHeader from "../../../../App/FeatureSet/Dashboard/src/Components/Header/Header";
import { HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS } from "../../../../App/FeatureSet/Dashboard/src/Components/Header/HeaderLiveCounts";
import ProjectProducts from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";

/*
 * BEING ON DUTY IS A STATE, AND THE TOP BAR SAYS SO WHILE IT LASTS (#16254).
 *
 * "On duty for 1 policy" was a line of the bell, which only whoever opened
 * the bell found. It is a pill in the top bar now, on every page: there
 * while any on-call policy, in any of the person's projects, would page
 * them, gone with the shift, and it opens My On-Call Policies. The bell has
 * nothing of it.
 *
 * The real header is drawn; its reads are answered here.
 */

const getMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();
const currentProjectIdMock: MockFunction = getJestMockFunction();

const PROJECT_A: string = "16254000-0000-4000-8000-00000000000a";
const PROJECT_B: string = "16254000-0000-4000-8000-00000000000b";
const POLICY_A: string = "16254000-0000-4000-8000-0000000000a1";
const POLICY_B: string = "16254000-0000-4000-8000-0000000000b1";
const POLICY_C: string = "16254000-0000-4000-8000-0000000000c1";

const ON_DUTY_PATH: string =
  "/on-call-duty-policy/current-on-duty-escalation-policies";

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
      getCommonHeaders: (options?: { isMultiTenantRequest?: boolean }) => {
        return options?.isMultiTenantRequest
          ? { "is-multi-tenant-query": "true" }
          : { tenantid: currentProjectIdMock()?.toString() };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return currentProjectIdMock();
      },
    },
  };
});

jest.mock("../../../UI/Utils/Realtime", () => {
  return {
    __esModule: true,
    default: {
      listenToModelEvent: () => {
        return () => {};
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

type RuleList =
  | "escalationRulesByUser"
  | "escalationRulesByTeam"
  | "escalationRulesBySchedule";

// The server's answer: the policies that page the person, by what names them.
function onDuty(
  policies: Partial<Record<RuleList, Array<string>>>,
): HTTPResponse<JSONObject> {
  const rules: (list: RuleList) => Array<JSONObject> = (
    list: RuleList,
  ): Array<JSONObject> => {
    return (policies[list] || []).map((id: string): JSONObject => {
      return { onCallDutyPolicy: { _id: id, name: `Policy ${id}` } };
    });
  };

  return new HTTPResponse<JSONObject>(
    200,
    {
      escalationRulesByUser: rules("escalationRulesByUser"),
      escalationRulesByTeam: rules("escalationRulesByTeam"),
      escalationRulesBySchedule: rules("escalationRulesBySchedule"),
    },
    {},
  );
}

function project(id: string): Project {
  const result: Project = new Project();
  result.id = new ObjectID(id);
  result.name = "Example project";
  return result;
}

function header(
  selectedProject: Project | null,
  onSsoAuthorizationRequired?: () => void,
): ReactElement {
  return (
    <DashboardHeader
      projects={[project(PROJECT_A), project(PROJECT_B)]}
      onProjectSelected={() => {}}
      showProjectModal={false}
      onProjectModalClose={() => {}}
      selectedProject={selectedProject}
      onSsoAuthorizationRequired={onSsoAuthorizationRequired}
    />
  );
}

function selectCurrentProject(id: string | null): void {
  currentProjectIdMock.mockImplementation(() => {
    return id ? new ObjectID(id) : null;
  });
}

async function draw(element: ReactElement): Promise<ReturnType<typeof render>> {
  const view: ReturnType<typeof render> = render(element);
  await act(async () => {});
  return view;
}

function pill(): HTMLElement | null {
  return screen.queryByTestId("on-duty-pill");
}

function openNotifications(): void {
  fireEvent.click(screen.getByRole("button", { name: "View notifications" }));
}

async function pass(ms: number): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(ms);
  });
}

beforeEach(() => {
  jest.useFakeTimers();
  // The slow re-read's jitter: none.
  jest.spyOn(Math, "random").mockReturnValue(0.5);
  jest.clearAllMocks();
  selectCurrentProject(PROJECT_A);
  getMock.mockResolvedValue(onDuty({}));
  countMock.mockResolvedValue(0);
});

afterEach(() => {
  cleanup();
  ProjectProducts.reset();
  ProjectProducts.setFetcher(null);
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("the on-duty pill", () => {
  test("is there while a policy would page the person, and opens My On-Call Policies", async () => {
    getMock.mockResolvedValue(onDuty({ escalationRulesByUser: [POLICY_A] }));
    await draw(header(project(PROJECT_A)));

    expect(pill()).toHaveTextContent(/^On duty$/);
    // A link: it opens in a new tab as any other does.
    expect(pill()?.tagName).toBe("A");
    expect(pill()).toHaveAttribute(
      "href",
      expect.stringContaining("/my-on-call-policies"),
    );
  });

  test("is not there for somebody nobody would page", async () => {
    await draw(header(project(PROJECT_A)));

    expect(getMock).toHaveBeenCalledTimes(1);
    expect(pill()).not.toBeInTheDocument();
    expect(screen.queryByText("On duty")).not.toBeInTheDocument();
  });

  test("says for how many policies, each counted once", async () => {
    getMock.mockResolvedValue(
      onDuty({
        escalationRulesByUser: [POLICY_A, POLICY_B],
        escalationRulesByTeam: [POLICY_B],
        escalationRulesBySchedule: [POLICY_A.toUpperCase(), POLICY_C],
      }),
    );
    await draw(header(project(PROJECT_A)));

    await act(async () => {
      fireEvent.mouseEnter(pill()!.parentElement!);
      jest.advanceTimersByTime(1000);
    });

    expect(screen.getByRole("tooltip")).toHaveTextContent(
      "On duty for 3 policies",
    );
  });

  // An icon alone in a narrower bar: the pointer was told more, the keyboard was not.
  test("says so to the keyboard too, and not for the focus a click leaves", async () => {
    getMock.mockResolvedValue(onDuty({ escalationRulesByUser: [POLICY_A] }));
    await draw(header(project(PROJECT_A)));

    await act(async () => {
      fireEvent.pointerDown(pill()!);
      pill()!.focus();
      jest.advanceTimersByTime(1000);
    });
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();

    await act(async () => {
      pill()!.blur();
      fireEvent.keyDown(document.body, { key: "Tab" });
      pill()!.focus();
      jest.advanceTimersByTime(1000);
    });
    expect(screen.getByRole("tooltip")).toHaveTextContent(
      "On duty for 1 policy",
    );
  });

  test("leaves the bell alone: no line, no number and no dot of its own", async () => {
    getMock.mockResolvedValue(onDuty({ escalationRulesByUser: [POLICY_A] }));
    await draw(header(project(PROJECT_A)));

    expect(
      screen.queryByTestId("notification-bell-count"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("notification-bell-dot"),
    ).not.toBeInTheDocument();

    openNotifications();

    expect(screen.getByTestId("notification-bell-empty")).toBeInTheDocument();
    expect(
      screen.getByTestId("notification-bell-dropdown"),
    ).not.toHaveTextContent(/on duty/i);
  });

  test("has its words from 1280px, and is its icon alone in a narrower bar, still read out", async () => {
    getMock.mockResolvedValue(onDuty({ escalationRulesByUser: [POLICY_A] }));
    await draw(header(project(PROJECT_A)));

    expect(screen.getByRole("link", { name: "On duty" })).toBe(pill());
    expect(screen.getByText("On duty")).toHaveClass("max-xl:sr-only");
    expect(screen.getByText("On duty")).not.toHaveClass("sr-only");
  });

  test("is left out while On-Call is switched off on the server", async () => {
    getMock.mockResolvedValue(onDuty({ escalationRulesByUser: [POLICY_A] }));
    ProjectProducts.setAnswer(PROJECT_A, {
      ...getEmptyProjectProductsAnswer(),
      offOnServer: { [ProductKey.OnCall]: ServerProductOffReason.SwitchedOff },
    });
    await draw(header(project(PROJECT_A)));

    expect(pill()).not.toBeInTheDocument();
  });

  test("is there in a project that hides On-Call: the person is on duty all the same", async () => {
    getMock.mockResolvedValue(onDuty({ escalationRulesByUser: [POLICY_B] }));
    ProjectProducts.setAnswer(PROJECT_A, {
      ...getEmptyProjectProductsAnswer(),
      hidden: [ProductKey.OnCall],
    });
    await draw(header(project(PROJECT_A)));

    expect(pill()).toBeInTheDocument();
  });
});

describe("what the person is on duty for", () => {
  test("is read once, for every project of theirs, whichever is open", async () => {
    getMock.mockResolvedValue(onDuty({ escalationRulesByUser: [POLICY_B] }));
    const view: ReturnType<typeof render> = await draw(header(null));

    expect(getMock).toHaveBeenCalledTimes(1);

    const request: { url: { toString: () => string }; headers: JSONObject } =
      getMock.mock.calls[0]?.[0];
    expect(request.url.toString()).toContain(ON_DUTY_PATH);
    expect(request.headers).toEqual({ "is-multi-tenant-query": "true" });

    // On call for one project is on call whichever project is on screen.
    for (const open of [PROJECT_A, PROJECT_B, null]) {
      selectCurrentProject(open);
      view.rerender(header(open ? project(open) : null));
      await act(async () => {});

      expect(pill()).toBeInTheDocument();
    }

    expect(getMock).toHaveBeenCalledTimes(1);
  });

  test("is read again now and then, so the pill comes and goes with the shift", async () => {
    await draw(header(project(PROJECT_A)));
    expect(pill()).not.toBeInTheDocument();

    getMock.mockResolvedValue(
      onDuty({ escalationRulesBySchedule: [POLICY_A] }),
    );
    await pass(HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS - 1000);
    expect(pill()).not.toBeInTheDocument();
    await pass(1000);
    expect(pill()).toBeInTheDocument();

    getMock.mockResolvedValue(onDuty({}));
    await pass(HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS);
    expect(pill()).not.toBeInTheDocument();
    expect(getMock).toHaveBeenCalledTimes(3);
  });

  test("stays as last known when it cannot be read again, without a word", async () => {
    getMock.mockResolvedValue(onDuty({ escalationRulesByUser: [POLICY_A] }));
    await draw(header(project(PROJECT_A)));

    getMock.mockRejectedValue(new Error("The connection was lost"));
    await pass(HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS);

    expect(getMock).toHaveBeenCalledTimes(2);
    expect(pill()).toBeInTheDocument();
    openNotifications();
    expect(
      screen.queryByTestId("on-call-lookup-failed"),
    ).not.toBeInTheDocument();
  });

  test("an answer that comes after a newer one is left out", async () => {
    let answerFirst!: (response: HTTPResponse<JSONObject>) => void;
    getMock.mockReturnValueOnce(
      new Promise<HTTPResponse<JSONObject>>(
        (resolve: (response: HTTPResponse<JSONObject>) => void) => {
          answerFirst = resolve;
        },
      ),
    );
    const view: ReturnType<typeof render> = await draw(
      header(project(PROJECT_A)),
    );

    view.unmount();
    getMock.mockResolvedValue(onDuty({}));
    await draw(header(project(PROJECT_A)));
    await act(async () => {
      answerFirst(onDuty({ escalationRulesByUser: [POLICY_A] }));
    });

    expect(pill()).not.toBeInTheDocument();
  });

  test.each(["rejection", "http failure"])(
    "a first read that fails by %s is said in the bell, never as off duty",
    async (failure: string) => {
      if (failure === "rejection") {
        getMock.mockRejectedValueOnce(new Error("Request failed"));
      } else {
        getMock.mockResolvedValueOnce(
          new HTTPErrorResponse(500, { message: "Request failed" }, {}),
        );
      }

      await draw(header(project(PROJECT_A)));

      // Not a dialog over the page: a line in the bell (#9120).
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      openNotifications();
      expect(
        screen.getByTestId("on-call-lookup-failed-reason"),
      ).toHaveTextContent("Request failed");

      getMock.mockResolvedValue(onDuty({ escalationRulesByUser: [POLICY_A] }));
      await act(async () => {
        fireEvent.click(screen.getByTestId("on-call-lookup-try-again"));
      });

      expect(
        screen.queryByTestId("on-call-lookup-failed"),
      ).not.toBeInTheDocument();
      expect(pill()).toBeInTheDocument();
    },
  );
});
