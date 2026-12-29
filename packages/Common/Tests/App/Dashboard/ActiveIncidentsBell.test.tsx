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
import HTTPResponse from "../../../Types/API/HTTPResponse";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Incident from "../../../Models/DatabaseModels/Incident";
import Project from "../../../Models/DatabaseModels/Project";
import Navigation from "../../../UI/Utils/Navigation";
import DashboardHeader from "../../../../App/FeatureSet/Dashboard/src/Components/Header/Header";

/*
 * THE BELL OPENS ACTIVE INCIDENTS ON WHAT IT COUNTS (#12604).
 *
 * Active Incidents lists every incident not resolved yet, from every project
 * the person belongs to, with Not acknowledged as a view of it. Here the
 * server has no batched counts (a rolling upgrade): the bell counts the
 * incidents nobody has acknowledged by themselves, cannot tell whose they
 * are, and opens the page on that view, so the number beside the entry and
 * the list it opens agree. What waits for the reader and what waits for
 * others: BellWaitingForYou.test.tsx.
 *
 * The real header and bell are drawn; only the header's own reads are
 * answered here.
 */

const getMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();

const PROJECT_ID: string = "12604000-0000-4000-8000-000000000001";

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
      getCommonHeaders: () => {
        return {
          tenantid: "12604000-0000-4000-8000-000000000001",
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID("12604000-0000-4000-8000-000000000001");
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

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { count?: number }): string => {
          return options?.count === undefined ? key : `${key}:${options.count}`;
        },
      };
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

interface CountRequest {
  modelType: unknown;
  query: JSONObject;
  requestOptions: { isMultiTenantRequest?: boolean };
}

function project(): Project {
  const result: Project = new Project();
  result.id = new ObjectID(PROJECT_ID);
  result.name = "Example project";
  return result;
}

function header(): ReactElement {
  const selected: Project = project();

  return (
    <DashboardHeader
      projects={[selected]}
      onProjectSelected={() => {}}
      showProjectModal={false}
      onProjectModalClose={() => {}}
      selectedProject={selected}
    />
  );
}

async function renderHeader(): Promise<void> {
  render(header());
  await act(async () => {});
}

function incidentCountRequests(): Array<CountRequest> {
  return countMock.mock.calls
    .map((call: Array<unknown>): CountRequest => {
      return call[0] as CountRequest;
    })
    .filter((request: CountRequest): boolean => {
      return request.modelType === Incident;
    });
}

let navigateSpy: ReturnType<typeof jest.spyOn>;

beforeEach(() => {
  jest.clearAllMocks();
  window.localStorage.clear();

  getMock.mockImplementation(async (...args: Array<unknown>) => {
    const url: string =
      (
        args[0] as { url?: { toString: () => string } } | undefined
      )?.url?.toString() || "";

    // Nobody's readiness is asked about here.
    if (url.includes("/on-call-readiness/user/")) {
      return new HTTPErrorResponse(500, { message: "Not asked here." }, {});
    }

    return new HTTPResponse<JSONObject>(
      200,
      {
        escalationRulesByUser: [],
        escalationRulesByTeam: [],
        escalationRulesBySchedule: [],
      },
      {},
    );
  });

  // Two incidents nobody has acknowledged yet; nothing else to tell.
  countMock.mockImplementation(async (request: unknown): Promise<number> => {
    return (request as CountRequest).modelType === Incident ? 2 : 0;
  });

  navigateSpy = jest
    .spyOn(Navigation, "navigate")
    .mockImplementation((() => {}) as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the bell's incidents", () => {
  test("are the ones nobody has acknowledged yet, in every project: the Not acknowledged view's", async () => {
    await renderHeader();

    const requests: Array<CountRequest> = incidentCountRequests();

    expect(requests).toHaveLength(1);
    expect(requests[0]!.query).toEqual({
      currentIncidentState: { isCreatedState: true },
    });
    expect(requests[0]!.requestOptions.isMultiTenantRequest).toBe(true);
  });

  test("open Active Incidents on Not acknowledged, not on every incident not resolved yet", async () => {
    await renderHeader();

    fireEvent.click(screen.getByRole("button", { name: "View notifications" }));

    const item: HTMLElement = screen.getByTestId(
      "notification-bell-item-incidents",
    );

    // Its words say which incidents it opens.
    expect(item).toHaveTextContent("2 Unacknowledged Incidents");

    fireEvent.click(item);

    expect(navigateSpy).toHaveBeenCalledTimes(1);
    expect((navigateSpy.mock.calls[0]![0] as Route).toString()).toBe(
      "/dashboard/active-incidents?view=not-acknowledged",
    );
  });
});
