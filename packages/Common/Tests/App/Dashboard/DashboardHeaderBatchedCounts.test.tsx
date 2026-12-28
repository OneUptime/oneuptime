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
import { DASHBOARD_HEADER_COUNTS_ROUTE } from "../../../Types/Dashboard/DashboardHeaderCounts";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import Project from "../../../Models/DatabaseModels/Project";
import AIInsightStatus from "../../../Types/AI/AIInsightStatus";
import ProductKey from "../../../Types/Product/ProductKey";
import { ProductUsage } from "../../../Types/Product/ProductUsage";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import DashboardHeader from "../../../../App/FeatureSet/Dashboard/src/Components/Header/Header";
import ProjectProducts from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import {
  COVERING_TIME_RANGE_PARAM_VALUE,
  getUnresolvedExceptionsListRoute,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ExceptionsCoveringTimeRange";
import Route from "../../../Types/API/Route";
import { getUnresolvedExceptionsClauses } from "../../../Types/Telemetry/UnresolvedExceptions";
import Navigation from "../../../UI/Utils/Navigation";

const getMock: MockFunction = getJestMockFunction();
const postMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();
const currentProjectIdMock: MockFunction = getJestMockFunction();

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
        const id: string | undefined = currentProjectIdMock()?.toString();
        return id ? { tenantid: id } : {};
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

const PROJECT_A: string = "11111111-1111-4111-8111-111111111111";
const PROJECT_B: string = "22222222-2222-4222-8222-222222222222";

function makeProject(id: string): Project {
  const p: Project = new Project();
  p.id = new ObjectID(id);
  p.name = `Project ${id}`;
  return p;
}

function renderHeader(selectedProject: Project | null): ReactElement {
  return (
    <DashboardHeader
      projects={selectedProject ? [selectedProject] : []}
      onProjectSelected={() => {}}
      showProjectModal={false}
      onProjectModalClose={() => {}}
      selectedProject={selectedProject}
    />
  );
}

function openNotifications(): void {
  fireEvent.click(screen.getByRole("button", { name: "View notifications" }));
}

describe("DashboardHeader batched notification counts (#11751)", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    currentProjectIdMock.mockImplementation(() => {
      return new ObjectID(PROJECT_A);
    });
    getMock.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          escalationRulesByUser: [],
          escalationRulesByTeam: [],
          escalationRulesBySchedule: [],
        },
        {},
      ),
    );
    countMock.mockResolvedValue(0);
  });

  afterEach(() => {
    cleanup();
    ProjectProducts.reset();
  });

  test("fetches all notification bell counts in a single batched POST with zero ModelAPI.count() calls", async () => {
    ProjectProducts.setAnswer(PROJECT_A, {
      ...getEmptyProjectProductsAnswer(),
      usage: {
        [ProductKey.Exceptions]: ProductUsage.InUse,
        [ProductKey.AIInsights]: ProductUsage.InUse,
      },
    });

    postMock.mockResolvedValueOnce(
      new HTTPResponse<JSONObject>(
        200,
        {
          incidentsCount: 2,
          alertsCount: 3,
          alertEpisodesCount: 0,
          incidentEpisodesCount: 0,
          invitationsCount: 1,
          securityCasesCount: 0,
          securityApprovalsCount: 0,
          dataSecurityIssuesCount: 0,
          dataObservabilityIssuesCount: 0,
          unresolvedExceptionsCount: 4,
          aiInsightsCount: 5,
        },
        {},
      ),
    );

    render(renderHeader(makeProject(PROJECT_A)));
    await act(async () => {});

    expect(postMock).toHaveBeenCalledTimes(1);
    const call: {
      url: { toString: () => string };
      data: JSONObject;
      headers: Record<string, string>;
    } = postMock.mock.calls[0]![0] as {
      url: { toString: () => string };
      data: JSONObject;
      headers: Record<string, string>;
    };
    expect(call.url.toString()).toContain(DASHBOARD_HEADER_COUNTS_ROUTE);
    expect(call.headers["tenantid"]).toBe(PROJECT_A);
    expect(call.data).toEqual({
      includeSecurityEvents: false,
      includeDataSecurity: false,
      includeDataObservability: false,
      includeExceptions: true,
      includeAiInsights: true,
    });
    // Zero per-model count fan-out when batched endpoint succeeds.
    expect(countMock).not.toHaveBeenCalled();

    openNotifications();
    expect(
      screen.getByText("header.unresolvedExceptionsOther:4"),
    ).toBeInTheDocument();
    expect(screen.getByText("header.aiInsightsNewOther:5")).toBeInTheDocument();
  });

  test("falls back gracefully to individual ModelAPI.count() calls on 404 (rolling upgrade safety)", async () => {
    postMock.mockResolvedValueOnce(
      new HTTPErrorResponse(404, { message: "Not Found" }, {}),
    );
    countMock.mockResolvedValue(2);

    render(renderHeader(makeProject(PROJECT_A)));
    await act(async () => {});

    expect(postMock).toHaveBeenCalledTimes(1);
    // All 5 baseline multi-tenant counts ran via fallback.
    expect(countMock).toHaveBeenCalledTimes(5);
  });

  test("the fallback count of AI insights reads what the server's does: what asks for attention, not what is only noted", async () => {
    ProjectProducts.setAnswer(PROJECT_A, {
      ...getEmptyProjectProductsAnswer(),
      usage: { [ProductKey.AIInsights]: ProductUsage.InUse },
    });
    postMock.mockResolvedValueOnce(
      new HTTPErrorResponse(404, { message: "Not Found" }, {}),
    );

    render(renderHeader(makeProject(PROJECT_A)));
    await act(async () => {});

    const insightQueries: Array<unknown> = countMock.mock.calls
      .map((call: Array<unknown>) => {
        return call[0] as { modelType: unknown; query: unknown };
      })
      .filter((args: { modelType: unknown }): boolean => {
        return args.modelType === AIInsight;
      })
      .map((args: { query: unknown }): unknown => {
        return args.query;
      });

    expect(insightQueries).toEqual([
      {
        projectId: new ObjectID(PROJECT_A),
        status: AIInsightStatus.ActionRequired,
      },
    ]);
  });

  test("ignores a stale batched response from an earlier project after switching projects", async () => {
    let resolveOld!: (resp: HTTPResponse<JSONObject>) => void;
    const oldPromise: Promise<HTTPResponse<JSONObject>> = new Promise(
      (resolve: (resp: HTTPResponse<JSONObject>) => void) => {
        resolveOld = resolve;
      },
    );

    ProjectProducts.setAnswer(PROJECT_A, {
      ...getEmptyProjectProductsAnswer(),
      usage: { [ProductKey.Exceptions]: ProductUsage.InUse },
    });
    ProjectProducts.setAnswer(PROJECT_B, {
      ...getEmptyProjectProductsAnswer(),
      usage: { [ProductKey.Exceptions]: ProductUsage.InUse },
    });

    postMock.mockReturnValueOnce(oldPromise);
    const view: ReturnType<typeof render> = render(
      renderHeader(makeProject(PROJECT_A)),
    );

    currentProjectIdMock.mockImplementation(() => {
      return new ObjectID(PROJECT_B);
    });
    postMock.mockResolvedValueOnce(
      new HTTPResponse<JSONObject>(
        200,
        {
          incidentsCount: 0,
          alertsCount: 0,
          alertEpisodesCount: 0,
          incidentEpisodesCount: 0,
          invitationsCount: 0,
          securityCasesCount: 0,
          securityApprovalsCount: 0,
          dataSecurityIssuesCount: 0,
          dataObservabilityIssuesCount: 0,
          unresolvedExceptionsCount: 1,
          aiInsightsCount: 0,
        },
        {},
      ),
    );
    view.rerender(renderHeader(makeProject(PROJECT_B)));
    await act(async () => {});

    // Stale response from PROJECT_A arrives late — must be discarded.
    await act(async () => {
      resolveOld(
        new HTTPResponse<JSONObject>(
          200,
          {
            incidentsCount: 0,
            alertsCount: 0,
            alertEpisodesCount: 0,
            incidentEpisodesCount: 0,
            invitationsCount: 0,
            securityCasesCount: 0,
            securityApprovalsCount: 0,
            dataSecurityIssuesCount: 0,
            dataObservabilityIssuesCount: 0,
            unresolvedExceptionsCount: 99,
            aiInsightsCount: 0,
          },
          {},
        ),
      );
    });

    openNotifications();
    expect(
      screen.getByText("header.unresolvedExceptionsOne:1"),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("header.unresolvedExceptionsOther:99"),
    ).toBeNull();
  });
});

/*
 * Issue #13131: the bell's unresolved exceptions count has no time limit,
 * and opened the Exceptions list in its default window, Past 1 Day - an
 * empty list under a bell that said 4. It opens on every one it counted.
 */
describe("the bell's unresolved exceptions open on every one counted (#13131)", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    currentProjectIdMock.mockImplementation(() => {
      return new ObjectID(PROJECT_A);
    });
    getMock.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          escalationRulesByUser: [],
          escalationRulesByTeam: [],
          escalationRulesBySchedule: [],
        },
        {},
      ),
    );
    countMock.mockResolvedValue(0);
    ProjectProducts.setAnswer(PROJECT_A, {
      ...getEmptyProjectProductsAnswer(),
      usage: { [ProductKey.Exceptions]: ProductUsage.InUse },
    });
  });

  afterEach(() => {
    cleanup();
    ProjectProducts.reset();
    jest.restoreAllMocks();
  });

  test("REGRESSION: a click opens the Unresolved list asking for a window covering every one, of every class", async () => {
    const navigateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation(() => {});
    postMock.mockResolvedValueOnce(
      new HTTPResponse<JSONObject>(
        200,
        {
          incidentsCount: 0,
          alertsCount: 0,
          alertEpisodesCount: 0,
          incidentEpisodesCount: 0,
          invitationsCount: 0,
          securityCasesCount: 0,
          securityApprovalsCount: 0,
          dataSecurityIssuesCount: 0,
          dataObservabilityIssuesCount: 0,
          unresolvedExceptionsCount: 4,
          aiInsightsCount: 0,
        },
        {},
      ),
    );

    render(renderHeader(makeProject(PROJECT_A)));
    await act(async () => {});

    openNotifications();
    fireEvent.click(screen.getByText("header.unresolvedExceptionsOther:4"));

    expect(navigateSpy).toHaveBeenCalledTimes(1);
    const route: Route = navigateSpy.mock.calls[0]![0] as Route;
    expect(route.toString()).toBe(
      getUnresolvedExceptionsListRoute().toString(),
    );
    // Before the fix: no `range=`, so the list read Past 1 Day.
    const params: URLSearchParams = new URLSearchParams(
      route.toString().split("?")[1],
    );
    expect(params.get("range")).toBe(COVERING_TIME_RANGE_PARAM_VALUE);
    expect(params.get("class")).toBe("all");
  });

  test("the fallback count reads what the server's does: every unresolved, unarchived, unmerged exception, at any time", async () => {
    postMock.mockResolvedValueOnce(
      new HTTPErrorResponse(404, { message: "Not Found" }, {}),
    );

    render(renderHeader(makeProject(PROJECT_A)));
    await act(async () => {});

    const exceptionCounts: Array<{ query: Record<string, unknown> }> =
      countMock.mock.calls
        .map((call: Array<unknown>): { query: Record<string, unknown> } => {
          return call[0] as { query: Record<string, unknown> };
        })
        .filter((args: { query: Record<string, unknown> }): boolean => {
          return "mergedIntoTelemetryExceptionId" in args.query;
        });

    expect(exceptionCounts).toHaveLength(1);
    expect(exceptionCounts[0]!.query).toEqual({
      projectId: new ObjectID(PROJECT_A),
      ...getUnresolvedExceptionsClauses(),
    });
  });
});
