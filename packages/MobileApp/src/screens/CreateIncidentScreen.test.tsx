import React from "react";
import { Alert, Platform, type ViewStyle } from "react-native";
import { HeaderHeightContext } from "@react-navigation/elements";
import {
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react-native";
import {
  createQueryWrapper,
  createTestQueryClient,
  makeColor,
} from "../__tests__/testSupport";
import { styleAboveKeyboard } from "../__tests__/keyboard";
import { AppTopContext } from "../layout/appTop";
import CreateIncidentScreen from "./CreateIncidentScreen";
import type { QueryClient } from "@tanstack/react-query";
import type { ProjectItem } from "../api/types";

const mockCreateIncident: jest.Mock = jest.fn();
const mockFetchIncidentSeverities: jest.Mock = jest.fn();
const mockFetchIncidentTemplates: jest.Mock = jest.fn();
const mockFetchProjectDeclareIncidentSettings: jest.Mock = jest.fn();
const mockFetchProjectOnCallPolicies: jest.Mock = jest.fn();
const mockLinkAlertToIncident: jest.Mock = jest.fn();
const mockFetchMonitorOptions: jest.Mock = jest.fn();

let mockProjectList: ProjectItem[] = [
  { _id: "proj-1", name: "Checkout", slug: "checkout" },
];
let mockActiveProject: ProjectItem | null = {
  _id: "proj-1",
  name: "Checkout",
  slug: "checkout",
};

jest.mock("../api/incidentCommander", () => {
  return {
    DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS: {
      isOnCallPolicyRequired: false,
      isDeclaredByHandAcknowledged: false,
    },
    isForbiddenError: (err: unknown): boolean => {
      return (
        Boolean(err) &&
        typeof err === "object" &&
        (err as { isAxiosError?: boolean }).isAxiosError === true &&
        (err as { response?: { status?: number } }).response?.status === 403
      );
    },
    createIncident: (...args: unknown[]) => {
      return mockCreateIncident(...args);
    },
    fetchIncidentSeverities: (...args: unknown[]) => {
      return mockFetchIncidentSeverities(...args);
    },
    fetchIncidentTemplates: (...args: unknown[]) => {
      return mockFetchIncidentTemplates(...args);
    },
    fetchProjectDeclareIncidentSettings: (...args: unknown[]) => {
      return mockFetchProjectDeclareIncidentSettings(...args);
    },
    fetchProjectOnCallPolicies: (...args: unknown[]) => {
      return mockFetchProjectOnCallPolicies(...args);
    },
    linkAlertToIncident: (...args: unknown[]) => {
      return mockLinkAlertToIncident(...args);
    },
  };
});

jest.mock("../api/recordFilters", () => {
  return {
    fetchMonitorOptions: (...args: unknown[]) => {
      return mockFetchMonitorOptions(...args);
    },
  };
});

jest.mock("../hooks/useProject", () => {
  return {
    useProject: () => {
      return {
        projectList: mockProjectList,
        activeProject: mockActiveProject,
      };
    },
  };
});

jest.mock("../hooks/useScreenPadding", () => {
  return {
    useScreenPadding: () => {
      return 40;
    },
  };
});

function makeForbiddenError(): Error {
  return Object.assign(new Error("Request failed with status code 403"), {
    isAxiosError: true,
    response: { status: 403 },
  });
}

describe("CreateIncidentScreen", () => {
  const mockReplace: jest.Mock = jest.fn();
  const mockGoBack: jest.Mock = jest.fn();

  function createScreen(
    params?: React.ComponentProps<
      typeof CreateIncidentScreen
    >["route"]["params"],
  ): React.ReactElement {
    const client: QueryClient = createTestQueryClient();
    const Wrapper: React.ComponentType<{ children: React.ReactNode }> =
      createQueryWrapper(client);
    const props: React.ComponentProps<typeof CreateIncidentScreen> = {
      route: {
        key: "CreateIncident",
        name: "CreateIncident",
        params,
      },
      navigation: {
        replace: mockReplace,
        goBack: mockGoBack,
      },
    } as unknown as React.ComponentProps<typeof CreateIncidentScreen>;

    return (
      <Wrapper>
        <CreateIncidentScreen {...props} />
      </Wrapper>
    );
  }

  function renderScreen(
    ...params: Parameters<typeof createScreen>
  ): ReturnType<typeof render> {
    return render(createScreen(...params));
  }

  beforeEach(() => {
    jest.clearAllMocks();
    mockProjectList = [{ _id: "proj-1", name: "Checkout", slug: "checkout" }];
    mockActiveProject = { _id: "proj-1", name: "Checkout", slug: "checkout" };
    mockFetchIncidentSeverities.mockResolvedValue([
      {
        _id: "sev-1",
        name: "Critical",
        color: makeColor({ r: 239, g: 68, b: 68 }),
        order: 1,
      },
      {
        _id: "sev-2",
        name: "Major",
        color: makeColor({ r: 245, g: 158, b: 11 }),
        order: 2,
      },
    ]);
    mockFetchProjectDeclareIncidentSettings.mockResolvedValue({
      isOnCallPolicyRequired: false,
      isDeclaredByHandAcknowledged: false,
    });
    mockFetchProjectOnCallPolicies.mockResolvedValue([
      { _id: "pol-1", name: "Payments Primary" },
    ]);
    mockFetchIncidentTemplates.mockResolvedValue([]);
    mockLinkAlertToIncident.mockResolvedValue(undefined);
    mockFetchMonitorOptions.mockResolvedValue([
      { _id: "mon-1", name: "Checkout API" },
    ]);
    mockCreateIncident.mockResolvedValue({
      _id: "inc-new-1",
      title: "Checkout 503 outage",
    });
  });

  test("leaves none of the form under the keyboard, whatever stands above it", async () => {
    // A line that the app is offline, then the bar: the form is from 160 to 760.
    const style: ViewStyle = await styleAboveKeyboard(
      <AppTopContext.Provider value={60}>
        <HeaderHeightContext.Provider value={100}>
          {createScreen()}
        </HeaderHeightContext.Provider>
      </AppTopContext.Provider>,
      "create-incident-scroll",
      { height: 600, keysTop: 460 },
    );

    expect(style).toMatchObject(
      Platform.OS === "ios" ? { paddingBottom: 300 } : { height: 300 },
    );
  });

  test("declares an incident with title, description, severity, and optional policy & monitor", async () => {
    await renderScreen();

    const sevMajor: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("create-incident-severity-sev-2");

    expect(screen.getByTestId("create-incident-submit")).toBeDisabled();
    expect(
      screen.queryByTestId("create-incident-required-policy-card"),
    ).toBeNull();
    expect(
      screen.queryByTestId("create-incident-starts-acknowledged-banner"),
    ).toBeNull();

    await fireEvent.changeText(
      screen.getByTestId("create-incident-title"),
      "Checkout 503 outage",
    );
    await fireEvent.changeText(
      screen.getByTestId("create-incident-description"),
      "Elevated 503 responses on /api/checkout.",
    );
    await fireEvent.press(sevMajor);

    // Expand More options and pick both a policy and a monitor
    await fireEvent.press(screen.getByTestId("create-incident-more-options"));
    const policyChip: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("create-incident-policy-pol-1");
    const monitorChip: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("create-incident-monitor-mon-1");
    await fireEvent.press(policyChip);
    await fireEvent.press(monitorChip);

    await fireEvent.press(screen.getByTestId("create-incident-submit"));

    await waitFor(() => {
      expect(mockCreateIncident).toHaveBeenCalledWith("proj-1", {
        title: "Checkout 503 outage",
        description: "Elevated 503 responses on /api/checkout.",
        incidentSeverityId: "sev-2",
        monitorIds: ["mon-1"],
        onCallDutyPolicyIds: ["pol-1"],
      });
    });

    expect(mockReplace).toHaveBeenCalledWith("IncidentDetail", {
      incidentId: "inc-new-1",
      projectId: "proj-1",
    });
  });

  test("alerts friendly error when declaring fails", async () => {
    const alertSpy: jest.SpyInstance = jest
      .spyOn(Alert, "alert")
      .mockImplementation(() => {
        return undefined;
      });
    mockCreateIncident.mockRejectedValue(new Error("Permission denied"));

    await renderScreen();

    await screen.findByTestId("create-incident-severity-sev-1");
    await fireEvent.changeText(
      screen.getByTestId("create-incident-title"),
      "Database down",
    );
    await fireEvent.press(screen.getByTestId("create-incident-submit"));

    await waitFor(() => {
      expect(alertSpy).toHaveBeenCalledWith(
        "Could not declare incident",
        expect.any(String),
      );
    });
    expect(mockReplace).not.toHaveBeenCalled();
    alertSpy.mockRestore();
  });

  describe("when the project requires an on-call policy", () => {
    beforeEach(() => {
      mockFetchProjectDeclareIncidentSettings.mockResolvedValue({
        isOnCallPolicyRequired: true,
        isDeclaredByHandAcknowledged: true,
      });
    });

    test("promotes On-Call Policy out of More options, requires picking one before submitting, and suppresses the acknowledged-start notice", async () => {
      await renderScreen();

      await screen.findByTestId("create-incident-severity-sev-1");
      expect(
        await screen.findByTestId("create-incident-required-policy-card"),
      ).toBeTruthy();
      expect(
        screen.getByTestId("create-incident-policy-required-pill"),
      ).toBeTruthy();
      const policyChip: ReturnType<typeof screen.getByTestId> =
        await screen.findByTestId("create-incident-policy-pol-1");

      // Acknowledged-start banner is suppressed when on-call policy is required.
      expect(
        screen.queryByTestId("create-incident-starts-acknowledged-banner"),
      ).toBeNull();
      expect(
        screen.getByTestId("create-incident-policy-required-hint"),
      ).toBeTruthy();

      await fireEvent.changeText(
        screen.getByTestId("create-incident-title"),
        "Checkout down",
      );

      // Submit stays disabled until a policy is picked.
      expect(screen.getByTestId("create-incident-submit")).toBeDisabled();
      expect(mockCreateIncident).not.toHaveBeenCalled();

      // Picking a policy enables submit and hides the required helper hint.
      await fireEvent.press(policyChip);
      expect(
        screen.queryByTestId("create-incident-policy-required-hint"),
      ).toBeNull();
      expect(screen.getByTestId("create-incident-submit")).not.toBeDisabled();

      await fireEvent.press(screen.getByTestId("create-incident-submit"));

      await waitFor(() => {
        expect(mockCreateIncident).toHaveBeenCalledWith("proj-1", {
          title: "Checkout down",
          description: "",
          incidentSeverityId: "sev-1",
          monitorIds: [],
          onCallDutyPolicyIds: ["pol-1"],
        });
      });
    });

    test("shows a clear permission warning and keeps submit disabled when the user cannot view on-call policies (403)", async () => {
      mockFetchProjectOnCallPolicies.mockRejectedValue(makeForbiddenError());

      await renderScreen();

      await screen.findByTestId("create-incident-severity-sev-1");
      expect(
        await screen.findByTestId("create-incident-policy-permission-banner"),
      ).toBeTruthy();

      await fireEvent.changeText(
        screen.getByTestId("create-incident-title"),
        "Checkout down",
      );
      expect(screen.getByTestId("create-incident-submit")).toBeDisabled();
    });

    test("shows an empty-policies warning and keeps submit disabled when zero active policies are readable", async () => {
      mockFetchProjectOnCallPolicies.mockResolvedValue([]);

      await renderScreen();

      await screen.findByTestId("create-incident-severity-sev-1");
      expect(
        await screen.findByTestId("create-incident-policy-empty-banner"),
      ).toBeTruthy();

      await fireEvent.changeText(
        screen.getByTestId("create-incident-title"),
        "Checkout down",
      );
      expect(screen.getByTestId("create-incident-submit")).toBeDisabled();
    });

    test("shows a Retry action on transient policy load failures and recovers when tapped", async () => {
      mockFetchProjectOnCallPolicies
        .mockRejectedValueOnce(new Error("Temporary network error"))
        .mockResolvedValueOnce([{ _id: "pol-1", name: "Payments Primary" }]);

      await renderScreen();

      const retryButton: ReturnType<typeof screen.getByTestId> =
        await screen.findByTestId("create-incident-policy-retry");
      await fireEvent.press(retryButton);

      expect(
        await screen.findByTestId("create-incident-policy-pol-1"),
      ).toBeTruthy();
    });
  });

  describe("when the project starts incidents declared by hand acknowledged", () => {
    beforeEach(() => {
      mockFetchProjectDeclareIncidentSettings.mockResolvedValue({
        isOnCallPolicyRequired: false,
        isDeclaredByHandAcknowledged: true,
      });
    });

    test("shows the starts-acknowledged banner while no policy is picked, and hides it once a policy is selected", async () => {
      await renderScreen();

      await screen.findByTestId("create-incident-severity-sev-1");
      expect(
        await screen.findByTestId("create-incident-starts-acknowledged-banner"),
      ).toBeTruthy();

      await fireEvent.changeText(
        screen.getByTestId("create-incident-title"),
        "Investigating latency",
      );
      // Declaring without a policy is allowed (starts acknowledged).
      expect(screen.getByTestId("create-incident-submit")).not.toBeDisabled();

      // Expand More options: shows hint under policies, and picking one hides the banner.
      await fireEvent.press(screen.getByTestId("create-incident-more-options"));
      expect(
        await screen.findByTestId("create-incident-policy-acknowledged-hint"),
      ).toBeTruthy();

      const policyChip: ReturnType<typeof screen.getByTestId> =
        await screen.findByTestId("create-incident-policy-pol-1");
      await fireEvent.press(policyChip);

      expect(
        screen.queryByTestId("create-incident-starts-acknowledged-banner"),
      ).toBeNull();
    });
  });

  test("keeps monitors available in More options when optional on-call policy read is forbidden (403)", async () => {
    mockFetchProjectOnCallPolicies.mockRejectedValue(makeForbiddenError());

    await renderScreen();

    await screen.findByTestId("create-incident-severity-sev-1");
    await fireEvent.press(screen.getByTestId("create-incident-more-options"));

    expect(
      await screen.findByTestId("create-incident-monitor-mon-1"),
    ).toBeTruthy();
    expect(
      screen.getByText(
        "Your role cannot view on-call policies in this project.",
      ),
    ).toBeTruthy();
  });

  test("reloads declare settings and resets policy selections when switching projects", async () => {
    mockProjectList = [
      { _id: "proj-1", name: "Checkout", slug: "checkout" },
      { _id: "proj-2", name: "Internal", slug: "internal" },
    ];
    mockActiveProject = null;

    mockFetchProjectDeclareIncidentSettings.mockImplementation(
      async (pid: string) => {
        if (pid === "proj-1") {
          return {
            isOnCallPolicyRequired: true,
            isDeclaredByHandAcknowledged: false,
          };
        }
        return {
          isOnCallPolicyRequired: false,
          isDeclaredByHandAcknowledged: true,
        };
      },
    );

    await renderScreen();

    // Starts on proj-1 where an on-call policy is required.
    expect(
      await screen.findByTestId("create-incident-required-policy-card"),
    ).toBeTruthy();
    await fireEvent.changeText(
      screen.getByTestId("create-incident-title"),
      "Outage",
    );
    expect(screen.getByTestId("create-incident-submit")).toBeDisabled();

    // Switch to proj-2 where it is optional and starts acknowledged.
    await fireEvent.press(screen.getByTestId("create-incident-project-proj-2"));

    await waitFor(() => {
      expect(
        screen.queryByTestId("create-incident-required-policy-card"),
      ).toBeNull();
    });
    expect(
      await screen.findByTestId("create-incident-starts-acknowledged-banner"),
    ).toBeTruthy();
    expect(screen.getByTestId("create-incident-submit")).not.toBeDisabled();
  });

  test("applies an incident template to prefill title, description, severity, and links", async () => {
    mockFetchIncidentTemplates.mockResolvedValue([
      {
        _id: "tpl-1",
        templateName: "Database Outage",
        title: "Primary DB unreachable",
        description: "Connections timing out across eu-west-1.",
        incidentSeverityId: "sev-2",
        monitorIds: ["mon-1"],
        onCallDutyPolicyIds: ["pol-1"],
      },
    ]);

    await renderScreen();

    const tplChip: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("create-incident-template-tpl-1");
    await fireEvent.press(tplChip);

    expect(screen.getByTestId("create-incident-title").props.value).toBe(
      "Primary DB unreachable",
    );
    expect(screen.getByTestId("create-incident-description").props.value).toBe(
      "Connections timing out across eu-west-1.",
    );
    expect(screen.getByTestId("create-incident-submit")).not.toBeDisabled();
  });

  test("pre-fills from an alert and links the alert after declaring", async () => {
    await renderScreen({
      projectId: "proj-1",
      prefillTitle: "Disk almost full",
      prefillDescription: "Primary volume at 95%",
      prefillMonitorIds: ["mon-1"],
      sourceAlertId: "alert-99",
    });

    await screen.findByTestId("create-incident-severity-sev-1");
    expect(
      screen.getByTestId("create-incident-source-alert-banner"),
    ).toBeTruthy();
    expect(screen.getByTestId("create-incident-title").props.value).toBe(
      "Disk almost full",
    );

    await fireEvent.press(screen.getByTestId("create-incident-submit"));

    await waitFor(() => {
      expect(mockLinkAlertToIncident).toHaveBeenCalledWith(
        "proj-1",
        "inc-new-1",
        "alert-99",
      );
    });
  });

  test("searches monitors when more than 6 exist and offers Retry on monitor load error", async () => {
    mockFetchMonitorOptions.mockRejectedValueOnce(new Error("Network timeout"));
    await renderScreen();
    await screen.findByTestId("create-incident-severity-sev-1");
    await fireEvent.press(screen.getByTestId("create-incident-more-options"));

    const retryBtn: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("create-incident-monitors-retry");
    mockFetchMonitorOptions.mockResolvedValueOnce(
      Array.from({ length: 8 }, (_: unknown, i: number) => {
        return { _id: `m-${i}`, name: `Service ${i}` };
      }),
    );
    await fireEvent.press(retryBtn);

    const searchInput: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("create-incident-monitor-search");
    await fireEvent.changeText(searchInput, "Service 7");
    expect(screen.getByTestId("create-incident-monitor-m-7")).toBeTruthy();
    expect(screen.queryByTestId("create-incident-monitor-m-0")).toBeNull();
  });
});
