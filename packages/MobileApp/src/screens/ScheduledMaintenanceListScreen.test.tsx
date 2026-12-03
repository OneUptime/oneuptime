import React from "react";
import { fireEvent, render, screen } from "@testing-library/react-native";
import ScheduledMaintenanceListScreen from "./ScheduledMaintenanceListScreen";
import type {
  ProjectScheduledMaintenanceItem,
  ScheduledMaintenanceStateItem,
} from "../api/scheduledMaintenance";
import type { UseAllProjectScheduledMaintenancesResult } from "../hooks/useScheduledMaintenance";

const mockNavigate: jest.Mock = jest.fn();
const mockRouteParams: {
  current:
    | { initialFilter?: "all" | "ongoing" | "scheduled" | "ended" }
    | undefined;
} = { current: undefined };

jest.mock("@react-navigation/native", () => {
  return {
    useNavigation: () => {
      return { navigate: mockNavigate };
    },
    useRoute: () => {
      return { params: mockRouteParams.current };
    },
  };
});

jest.mock("../hooks/useProject", () => {
  return {
    useActiveProject: () => {
      return {
        activeProject: null,
        projectList: [
          { _id: "proj-1", name: "Acme Prod" },
          { _id: "proj-2", name: "Acme Staging" },
        ],
      };
    },
  };
});

jest.mock("../hooks/useHaptics", () => {
  return {
    useHaptics: () => {
      return { lightImpact: jest.fn() };
    },
  };
});

jest.mock("../hooks/useNow", () => {
  return {
    useNow: () => {
      return Date.parse("2026-12-01T11:00:00.000Z");
    },
  };
});

jest.mock("../hooks/useScreenPadding", () => {
  return {
    useScreenPadding: () => {
      return 24;
    },
  };
});

const mockRefetch: jest.Mock = jest.fn(async () => {
  return undefined;
});

const STATES: ScheduledMaintenanceStateItem[] = [
  {
    _id: "st-sched",
    name: "Scheduled",
    color: { r: 245, g: 158, b: 11 },
    order: 1,
    isScheduledState: true,
  },
  {
    _id: "st-ongoing",
    name: "Ongoing",
    color: { r: 59, g: 130, b: 246 },
    order: 2,
    isOngoingState: true,
  },
  {
    _id: "st-done",
    name: "Completed",
    color: { r: 16, g: 185, b: 129 },
    order: 3,
    isResolvedState: true,
  },
];

const SAMPLE_ITEMS: ProjectScheduledMaintenanceItem[] = [
  {
    projectId: "proj-1",
    projectName: "Acme Prod",
    item: {
      _id: "sm-ongoing",
      title: "Database Failover Drill",
      scheduledMaintenanceNumberWithPrefix: "SM-10",
      startsAt: "2026-12-01T10:30:00.000Z",
      endsAt: "2026-12-01T12:30:00.000Z",
      createdAt: "2026-11-30T10:00:00.000Z",
      projectId: "proj-1",
      currentScheduledMaintenanceStateId: "st-ongoing",
      currentScheduledMaintenanceState: STATES[1],
      monitors: [{ _id: "mon-1", name: "Checkout API" }],
    },
  },
  {
    projectId: "proj-2",
    projectName: "Acme Staging",
    item: {
      _id: "sm-upcoming",
      title: "TLS Certificate Rotation",
      scheduledMaintenanceNumberWithPrefix: "SM-11",
      startsAt: "2026-12-02T02:00:00.000Z",
      endsAt: "2026-12-02T04:00:00.000Z",
      createdAt: "2026-11-30T11:00:00.000Z",
      projectId: "proj-2",
      currentScheduledMaintenanceStateId: "st-sched",
      currentScheduledMaintenanceState: STATES[0],
      monitors: [{ _id: "mon-2", name: "Edge Gateway" }],
    },
  },
  {
    projectId: "proj-1",
    projectName: "Acme Prod",
    item: {
      _id: "sm-ended",
      title: "Redis Cluster Upgrade",
      scheduledMaintenanceNumberWithPrefix: "SM-9",
      startsAt: "2026-11-30T01:00:00.000Z",
      endsAt: "2026-11-30T03:00:00.000Z",
      createdAt: "2026-11-28T01:00:00.000Z",
      projectId: "proj-1",
      currentScheduledMaintenanceStateId: "st-done",
      currentScheduledMaintenanceState: STATES[2],
      monitors: [],
    },
  },
];

const mockHookState: { current: UseAllProjectScheduledMaintenancesResult } = {
  current: {
    items: SAMPLE_ITEMS,
    statesByProject: { "proj-1": STATES, "proj-2": STATES },
    isLoading: false,
    isError: false,
    isDenied: false,
    error: null,
    refetch: mockRefetch,
  },
};

jest.mock("../hooks/useScheduledMaintenance", () => {
  return {
    useAllProjectScheduledMaintenances: () => {
      return mockHookState.current;
    },
  };
});

describe("ScheduledMaintenanceListScreen", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    mockRouteParams.current = undefined;
    mockHookState.current = {
      items: SAMPLE_ITEMS,
      statesByProject: { "proj-1": STATES, "proj-2": STATES },
      isLoading: false,
      isError: false,
      isDenied: false,
      error: null,
      refetch: mockRefetch,
    };
  });

  test("groups Ongoing, Upcoming, and Completed windows and navigates to detail on press", async () => {
    await render(<ScheduledMaintenanceListScreen />);

    expect(screen.getByTestId("maintenance-section-ongoing")).toBeTruthy();
    expect(screen.getByTestId("maintenance-section-scheduled")).toBeTruthy();
    expect(screen.getByTestId("maintenance-section-ended")).toBeTruthy();
    expect(screen.getByText("Database Failover Drill")).toBeTruthy();
    expect(screen.getByText("Checkout API")).toBeTruthy();

    await fireEvent.press(screen.getByTestId("maintenance-card-sm-ongoing"));
    expect(mockNavigate).toHaveBeenCalledWith("ScheduledMaintenanceDetail", {
      maintenanceId: "sm-ongoing",
      projectId: "proj-1",
    });
  });

  test("filters by phase chip and search query, with Reset Filters restoring all", async () => {
    await render(<ScheduledMaintenanceListScreen />);

    await fireEvent.press(screen.getByLabelText("Ongoing maintenance"));
    expect(screen.getByText("Database Failover Drill")).toBeTruthy();
    expect(screen.queryByText("TLS Certificate Rotation")).toBeNull();
    expect(screen.queryByText("Redis Cluster Upgrade")).toBeNull();

    await fireEvent.changeText(
      screen.getByLabelText("Search scheduled maintenance"),
      "Nonexistent",
    );
    expect(screen.getByText("No Matching Maintenance")).toBeTruthy();

    await fireEvent.press(screen.getByText("Reset Filters"));
    expect(screen.getByText("TLS Certificate Rotation")).toBeTruthy();
    expect(screen.getByText("Redis Cluster Upgrade")).toBeTruthy();
  });

  test("renders permission empty state when access is denied", async () => {
    mockHookState.current = {
      items: [],
      statesByProject: {},
      isLoading: false,
      isError: false,
      isDenied: true,
      error: null,
      refetch: mockRefetch,
    };

    await render(<ScheduledMaintenanceListScreen />);

    expect(screen.getByText("Maintenance Not Accessible")).toBeTruthy();
  });

  test("renders error state with retry action when loading fails", async () => {
    mockHookState.current = {
      items: [],
      statesByProject: {},
      isLoading: false,
      isError: true,
      isDenied: false,
      error: new Error("Network offline"),
      refetch: mockRefetch,
    };

    await render(<ScheduledMaintenanceListScreen />);

    expect(screen.getByText("Could Not Load Maintenance")).toBeTruthy();
    await fireEvent.press(screen.getByText("Retry"));
    expect(mockRefetch).toHaveBeenCalledTimes(1);
  });
});
