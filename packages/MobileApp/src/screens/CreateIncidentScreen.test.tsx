import React from "react";
import { Alert } from "react-native";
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
  makeMonitor,
} from "../__tests__/testSupport";
import CreateIncidentScreen from "./CreateIncidentScreen";
import type { QueryClient } from "@tanstack/react-query";

const mockCreateIncident: jest.Mock = jest.fn();
const mockFetchIncidentSeverities: jest.Mock = jest.fn();
const mockFetchProjectOnCallPolicies: jest.Mock = jest.fn();
const mockFetchMonitors: jest.Mock = jest.fn();

jest.mock("../api/incidentCommander", () => {
  return {
    createIncident: (...args: unknown[]) => {
      return mockCreateIncident(...args);
    },
    fetchIncidentSeverities: (...args: unknown[]) => {
      return mockFetchIncidentSeverities(...args);
    },
    fetchProjectOnCallPolicies: (...args: unknown[]) => {
      return mockFetchProjectOnCallPolicies(...args);
    },
  };
});

jest.mock("../api/monitors", () => {
  return {
    fetchMonitors: (...args: unknown[]) => {
      return mockFetchMonitors(...args);
    },
  };
});

jest.mock("../hooks/useProject", () => {
  return {
    useProject: () => {
      return {
        projectList: [{ _id: "proj-1", name: "Checkout" }],
        activeProject: { _id: "proj-1", name: "Checkout" },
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

describe("CreateIncidentScreen", () => {
  const mockReplace: jest.Mock = jest.fn();
  const mockGoBack: jest.Mock = jest.fn();

  beforeEach(() => {
    jest.clearAllMocks();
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
    mockFetchProjectOnCallPolicies.mockResolvedValue([
      { _id: "pol-1", name: "Payments Primary" },
    ]);
    mockFetchMonitors.mockResolvedValue({
      data: [makeMonitor({ _id: "mon-1", name: "Checkout API" })],
      count: 1,
    });
    mockCreateIncident.mockResolvedValue({
      _id: "inc-new-1",
      title: "Checkout 503 outage",
    });
  });

  test("declares an incident with title, description, severity, and optional policy & monitor", async () => {
    const client: QueryClient = createTestQueryClient();
    const Wrapper: React.ComponentType<{ children: React.ReactNode }> =
      createQueryWrapper(client);
    const props: React.ComponentProps<typeof CreateIncidentScreen> = {
      route: {
        key: "CreateIncident",
        name: "CreateIncident",
        params: undefined,
      },
      navigation: {
        replace: mockReplace,
        goBack: mockGoBack,
      },
    } as unknown as React.ComponentProps<typeof CreateIncidentScreen>;

    await render(
      <Wrapper>
        <CreateIncidentScreen {...props} />
      </Wrapper>,
    );

    const sevMajor: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("create-incident-severity-sev-2");

    expect(screen.getByTestId("create-incident-submit")).toBeDisabled();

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

    const client: QueryClient = createTestQueryClient();
    const Wrapper: React.ComponentType<{ children: React.ReactNode }> =
      createQueryWrapper(client);
    const props: React.ComponentProps<typeof CreateIncidentScreen> = {
      route: {
        key: "CreateIncident",
        name: "CreateIncident",
        params: undefined,
      },
      navigation: {
        replace: mockReplace,
        goBack: mockGoBack,
      },
    } as unknown as React.ComponentProps<typeof CreateIncidentScreen>;

    await render(
      <Wrapper>
        <CreateIncidentScreen {...props} />
      </Wrapper>,
    );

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
});
