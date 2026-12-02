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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getItemMock: MockFunction = getJestMockFunction();
const navigateMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return ["ProjectOwner"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: ["ProjectOwner"] };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "11675300-0000-4000-8000-000000000001";
          },
        };
      },
      getCurrentProject: (): null => {
        return null;
      },
      getCurrentPlan: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      getLastParamAsObjectID: () => {
        return {
          toString: (): string => {
            return "11675300-0000-4000-8000-000000000002";
          },
        };
      },
      navigate: (...args: Array<any>) => {
        return navigateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<any>) => {
        return getItemMock(...args);
      },
      getList: async () => {
        return { data: [], count: 0, skip: 0, limit: 50 };
      },
      count: async () => {
        return 0;
      },
    },
  };
});

// Stub lower overview cards so this test focuses on the ResourceHeroLayout hero & Edit modal.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthRecordFindings",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/CustomFields/OverviewCustomFields",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallPolicySummary",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/Readiness/ResponderReadinessCard",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/UsedBy/UsedByCard",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallDutyPolicyFeed",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/SendTestPageModal",
  () => {
    return {
      __esModule: true,
      default: (props: { target: { kind: string; policyId?: string } }) => {
        return (
          <div
            data-testid="mock-send-test-page-modal"
            data-target-kind={props.target.kind}
            data-policy-id={props.target.policyId || ""}
          >
            Test Policy Modal
          </div>
        );
      },
    };
  },
);

import OnCallDutyPolicyView from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutyPolicy/Index";
import {
  RESOURCE_HERO_CONTROLS_TEST_ID,
  RESOURCE_HERO_IDENTITY_TEST_ID,
  RESOURCE_HERO_TOP_ROW_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/ResourceHeroLayout";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import Route from "../../../Types/API/Route";

describe("OnCallDutyPolicy Overview ResourceHeroLayout (issue #11675)", () => {
  beforeEach(() => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy._id = "11675300-0000-4000-8000-000000000002";
    policy.name = "Platform Primary" as never;
    policy.description =
      "Primary escalation policy for platform services." as never;
    policy.isArchived = false;
    policy.labels = [];

    getItemMock.mockResolvedValue(policy);
  });

  afterEach(() => {
    cleanup();
    jest.clearAllMocks();
  });

  test("renders ResourceHeroLayout with policy name, Active badge, description, and key controls", async () => {
    render(
      <MemoryRouter>
        <OnCallDutyPolicyView
          pageRoute={new Route("/")}
          currentProject={null}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId(RESOURCE_HERO_TOP_ROW_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId(RESOURCE_HERO_IDENTITY_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId(RESOURCE_HERO_CONTROLS_TEST_ID),
    ).toBeInTheDocument();

    expect(
      screen.getByRole("heading", { level: 1, name: "Platform Primary" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("on-call-policy-status-pill")).toHaveTextContent(
      "Active",
    );
    expect(
      screen.getByText("Primary escalation policy for platform services."),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("on-call-policy-hero-test-policy"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("on-call-policy-hero-escalation-rules"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("on-call-policy-hero-edit")).toBeInTheDocument();
  });

  test("navigates to Escalation Rules, opens Edit modal, and opens Test this policy modal from hero controls", async () => {
    render(
      <MemoryRouter>
        <OnCallDutyPolicyView
          pageRoute={new Route("/")}
          currentProject={null}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );

    const testPolicyBtn: HTMLElement = await screen.findByTestId(
      "on-call-policy-hero-test-policy",
    );
    expect(testPolicyBtn).toHaveTextContent("Test this policy");
    fireEvent.click(testPolicyBtn);
    const testModal: HTMLElement = await screen.findByTestId(
      "mock-send-test-page-modal",
    );
    expect(testModal).toHaveAttribute("data-target-kind", "policy");
    expect(testModal).toHaveAttribute(
      "data-policy-id",
      "11675300-0000-4000-8000-000000000002",
    );

    const escalationBtn: HTMLElement = await screen.findByTestId(
      "on-call-policy-hero-escalation-rules",
    );
    fireEvent.click(escalationBtn);
    expect(navigateMock).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("on-call-policy-hero-edit"));
    await waitFor(() => {
      expect(screen.getByText("Edit On-Call Policy")).toBeInTheDocument();
    });
  });

  test("hides Test this policy in hero when policy is archived", async () => {
    const archivedPolicy: OnCallDutyPolicy = new OnCallDutyPolicy();
    archivedPolicy._id = "11675300-0000-4000-8000-000000000002";
    archivedPolicy.name = "Legacy Policy" as never;
    archivedPolicy.isArchived = true;
    archivedPolicy.labels = [];
    getItemMock.mockResolvedValue(archivedPolicy);

    render(
      <MemoryRouter>
        <OnCallDutyPolicyView
          pageRoute={new Route("/")}
          currentProject={null}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId("on-call-policy-status-pill"),
    ).toHaveTextContent("Archived");
    expect(
      screen.queryByTestId("on-call-policy-hero-test-policy"),
    ).not.toBeInTheDocument();
  });
});
