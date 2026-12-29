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
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import DataSecurityIssue from "../../../Models/DatabaseModels/DataSecurityIssue";
import Project from "../../../Models/DatabaseModels/Project";
import SecurityPlaybookRun from "../../../Models/DatabaseModels/SecurityPlaybookRun";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import ProductKey from "../../../Types/Product/ProductKey";
import { ProductUsage } from "../../../Types/Product/ProductUsage";
import {
  getEmptyProjectProductsAnswer,
  PROJECT_PRODUCTS_ROUTE,
} from "../../../Types/Product/ProjectProductsAnswer";
import { ServerProductOffReason } from "../../../Types/Product/ServerProducts";
import DashboardHeader from "../../../../App/FeatureSet/Dashboard/src/Components/Header/Header";
import ProjectProducts from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";

const getMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();
const currentProjectIdMock: MockFunction = getJestMockFunction();

/*
 * The bell's "Finish setting up your notifications" reads the person's own
 * readiness through API.get as well; NotificationSetupBell covers it, so
 * here it asks nothing and shows nothing.
 */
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
      getCommonHeaders: () => {
        return {
          tenantid: currentProjectIdMock()?.toString(),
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
        return new ObjectID("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa");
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

/*
 * Keep the real header, notification bell, and error modal. These unrelated
 * controls have their own effects and are covered by the header layout tests.
 */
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

const PROJECT_A: string = "11111111-1111-1111-1111-111111111111";
const PROJECT_B: string = "22222222-2222-2222-2222-222222222222";

interface DeferredResponse {
  promise: Promise<HTTPResponse<JSONObject> | HTTPErrorResponse>;
  resolve: (response: HTTPResponse<JSONObject> | HTTPErrorResponse) => void;
}

function deferredResponse(): DeferredResponse {
  let resolve!: DeferredResponse["resolve"];

  const promise: DeferredResponse["promise"] = new Promise(
    (resolvePromise: DeferredResponse["resolve"]) => {
      resolve = resolvePromise;
    },
  );

  return { promise, resolve };
}

// Nobody is on duty here: OnDutyInTheTopBar covers the pill.
function offDuty(): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(
    200,
    {
      escalationRulesByUser: [],
      escalationRulesByTeam: [],
      escalationRulesBySchedule: [],
    },
    {},
  );
}

/*
 * How the server answers the products of a project, the read every page of it
 * makes: `answers` by the project the request names. Anything else is the
 * on-call policies.
 */
type ProductsAnswer = () => Promise<
  HTTPResponse<JSONObject> | HTTPErrorResponse
>;

function answerProducts(answers: Record<string, ProductsAnswer>): void {
  getMock.mockImplementation(
    (request: {
      url: { toString: () => string };
      headers: { tenantid?: string };
    }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
      const answer: ProductsAnswer | undefined = request.url
        .toString()
        .includes(PROJECT_PRODUCTS_ROUTE)
        ? answers[request.headers.tenantid || ""]
        : undefined;

      return answer ? answer() : Promise.resolve(offDuty());
    },
  );
}

function refusedForSso(): HTTPErrorResponse {
  return new HTTPErrorResponse(
    406,
    { message: "SSO Authorization Required" },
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
      projects={selectedProject ? [selectedProject] : []}
      onProjectSelected={() => {}}
      showProjectModal={false}
      onProjectModalClose={() => {}}
      selectedProject={selectedProject}
      onSsoAuthorizationRequired={onSsoAuthorizationRequired}
    />
  );
}

function selectCurrentProject(id: string | null): void {
  // The real getter constructs a new ObjectID on every call.
  currentProjectIdMock.mockImplementation(() => {
    return id ? new ObjectID(id) : null;
  });
}

function openNotifications(): void {
  fireEvent.click(screen.getByRole("button", { name: "View notifications" }));
}

beforeEach(() => {
  jest.clearAllMocks();
  selectCurrentProject(PROJECT_A);
  getMock.mockResolvedValue(offDuty());
  countMock.mockResolvedValue(0);
});

afterEach(() => {
  cleanup();
  ProjectProducts.reset();
});

/*
 * A project that asks for its single sign-on refuses every read of it until
 * the person has signed in with it. ModelAPI's redirect needs the project's
 * details cached, and the shell's own otherwise hears only about billing. So
 * the header tells the shell, which sends the person to the project's SSO
 * page, by the read of the project's products (ProjectProductsStore).
 */
describe("a project that asks for its single sign-on", () => {
  test("is told to the shell once, and is no failure the bell speaks of", async () => {
    const onSsoAuthorizationRequired: MockFunction = getJestMockFunction();
    answerProducts({
      [PROJECT_A]: () => {
        return Promise.resolve(refusedForSso());
      },
    });
    const view: ReturnType<typeof render> = render(
      header(project(PROJECT_A), onSsoAuthorizationRequired),
    );
    expect(onSsoAuthorizationRequired).not.toHaveBeenCalled();

    await act(async () => {
      await ProjectProducts.load(PROJECT_A);
    });
    view.rerender(header(project(PROJECT_A), onSsoAuthorizationRequired));
    await act(async () => {
      await ProjectProducts.load(PROJECT_A);
    });

    expect(onSsoAuthorizationRequired).toHaveBeenCalledTimes(1);
    openNotifications();
    expect(
      screen.queryByTestId("on-call-lookup-failed"),
    ).not.toBeInTheDocument();
  });

  test("no other failure is taken for one", async () => {
    const onSsoAuthorizationRequired: MockFunction = getJestMockFunction();
    answerProducts({
      [PROJECT_A]: () => {
        return Promise.resolve(
          new HTTPErrorResponse(500, { message: "Request failed" }, {}),
        );
      },
      [PROJECT_B]: () => {
        return Promise.reject(new Error("The connection was lost"));
      },
    });
    const view: ReturnType<typeof render> = render(
      header(project(PROJECT_A), onSsoAuthorizationRequired),
    );

    for (const id of [PROJECT_A, PROJECT_B]) {
      selectCurrentProject(id);
      view.rerender(header(project(id), onSsoAuthorizationRequired));
      await act(async () => {
        await ProjectProducts.load(id);
      });
    }

    expect(onSsoAuthorizationRequired).not.toHaveBeenCalled();
  });

  test("a project the person has left is not told of", async () => {
    const onSsoAuthorizationRequired: MockFunction = getJestMockFunction();
    const oldRequest: DeferredResponse = deferredResponse();
    answerProducts({
      [PROJECT_A]: () => {
        return oldRequest.promise;
      },
    });
    const view: ReturnType<typeof render> = render(
      header(project(PROJECT_A), onSsoAuthorizationRequired),
    );
    const oldRead: Promise<void> = ProjectProducts.load(PROJECT_A);

    selectCurrentProject(PROJECT_B);
    view.rerender(header(project(PROJECT_B), onSsoAuthorizationRequired));
    await act(async () => {
      oldRequest.resolve(refusedForSso());
      await oldRead;
    });

    expect(onSsoAuthorizationRequired).not.toHaveBeenCalled();
  });
});

describe("the counts of the products a project uses", () => {
  test("product-gated bell counts fire zero extra queries when unused, and surface open signals only for in-use visible products (#11668)", async () => {
    // Unused products: only the 5 baseline multi-tenant bell counts fire.
    const unusedView: ReturnType<typeof render> = render(
      header(project(PROJECT_A)),
    );
    await act(async () => {});
    const baselineModels: Array<unknown> = countMock.mock.calls.map(
      (call: Array<unknown>): unknown => {
        return (call[0] as { modelType: unknown }).modelType;
      },
    );
    expect(baselineModels).not.toContain(SecurityPlaybookRun);
    expect(baselineModels).not.toContain(DataSecurityIssue);
    expect(baselineModels).not.toContain(TelemetryException);
    expect(baselineModels).not.toContain(AIInsight);
    unusedView.unmount();

    countMock.mockClear();
    countMock.mockImplementation((...args: Array<unknown>): Promise<number> => {
      const modelType: unknown = (args[0] as { modelType: unknown }).modelType;
      if (modelType === SecurityPlaybookRun) {
        return Promise.resolve(2);
      }
      if (modelType === DataSecurityIssue) {
        return Promise.resolve(3);
      }
      if (modelType === TelemetryException) {
        return Promise.resolve(1);
      }
      if (modelType === AIInsight) {
        return Promise.resolve(4);
      }
      return Promise.resolve(0);
    });

    ProjectProducts.setAnswer(PROJECT_A, {
      ...getEmptyProjectProductsAnswer(),
      usage: {
        [ProductKey.SecurityEvents]: ProductUsage.InUse,
        [ProductKey.DataSecurity]: ProductUsage.InUse,
        [ProductKey.Exceptions]: ProductUsage.InUse,
        [ProductKey.AIInsights]: ProductUsage.InUse,
      },
      // DataSecurity hidden, AIInsights switched off on server: neither should query or render.
      hidden: [ProductKey.DataSecurity],
      offOnServer: {
        [ProductKey.AIInsights]: ServerProductOffReason.SwitchedOff,
      },
    });

    render(header(project(PROJECT_A)));
    await act(async () => {});

    const activeModels: Array<unknown> = countMock.mock.calls.map(
      (call: Array<unknown>): unknown => {
        return (call[0] as { modelType: unknown }).modelType;
      },
    );
    expect(activeModels).toContain(SecurityPlaybookRun);
    expect(activeModels).toContain(TelemetryException);
    expect(activeModels).not.toContain(DataSecurityIssue);
    expect(activeModels).not.toContain(AIInsight);

    openNotifications();
    expect(
      screen.getByText("header.securityApprovalsPendingOther:2"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("header.unresolvedExceptionsOne:1"),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("header.dataSecurityIssuesOpenOther:3"),
    ).toBeNull();
    expect(screen.queryByText("header.aiInsightsNewOther:4")).toBeNull();
  });
});
