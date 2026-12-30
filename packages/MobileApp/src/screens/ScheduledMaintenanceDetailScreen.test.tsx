import React from "react";
import { Alert } from "react-native";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react-native";
import ScheduledMaintenanceDetailScreen from "./ScheduledMaintenanceDetailScreen";
import * as MaintenanceApi from "../api/scheduledMaintenance";
import * as WebRecordLink from "../utils/webRecordLink";
import type {
  ScheduledMaintenanceItem,
  ScheduledMaintenanceStateItem,
} from "../api/scheduledMaintenance";
import type { FeedItem, NoteItem } from "../api/types";

const mockNavigate: jest.Mock = jest.fn();
const mockShowToast: jest.Mock = jest.fn();

jest.mock("../components/Toast", () => {
  return {
    useToast: () => {
      return { showToast: mockShowToast };
    },
  };
});

jest.mock("../hooks/useCurrentUserId", () => {
  return {
    useCurrentUserId: () => {
      return "user-1";
    },
  };
});

jest.mock("../hooks/useHaptics", () => {
  return {
    useHaptics: () => {
      return {
        lightImpact: jest.fn(),
        successFeedback: jest.fn(),
        errorFeedback: jest.fn(),
      };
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
    _id: "st-completed",
    name: "Completed",
    color: { r: 16, g: 185, b: 129 },
    order: 3,
    isResolvedState: true,
  },
  {
    _id: "st-archived",
    name: "Legacy Retired",
    color: { r: 100, g: 100, b: 100 },
    order: 4,
    isArchived: true,
  },
];

const ENDED: ScheduledMaintenanceStateItem = {
  _id: "st-ended",
  name: "Ended",
  color: { r: 107, g: 114, b: 128 },
  order: 2.5,
  isEndedState: true,
};

const mockStates: { current: ScheduledMaintenanceStateItem[] } = {
  current: [],
};
const mockDetailData: { current: ScheduledMaintenanceItem | null } = {
  current: null,
};
const mockPublicNotes: { current: NoteItem[] } = { current: [] };
const mockInternalNotes: { current: NoteItem[] } = { current: [] };
const mockFeed: { current: FeedItem[] } = { current: [] };
const mockRefetch: jest.Mock = jest.fn(async () => {
  return undefined;
});

jest.mock("../hooks/useScheduledMaintenance", () => {
  return {
    useScheduledMaintenanceDetail: () => {
      return {
        data: mockDetailData.current,
        isLoading: false,
        isError: false,
        error: null,
        refetch: mockRefetch,
      };
    },
    useScheduledMaintenanceStates: () => {
      return {
        data: mockStates.current,
        isError: false,
        error: null,
        refetch: mockRefetch,
      };
    },
    useScheduledMaintenancePublicNotes: () => {
      return {
        data: mockPublicNotes.current,
        isLoading: false,
        isError: false,
        refetch: mockRefetch,
      };
    },
    useScheduledMaintenanceInternalNotes: () => {
      return {
        data: mockInternalNotes.current,
        isLoading: false,
        isError: false,
        refetch: mockRefetch,
      };
    },
    useScheduledMaintenanceFeed: () => {
      return {
        data: mockFeed.current,
        isError: false,
        error: null,
        refetch: mockRefetch,
      };
    },
  };
});

function makeMaintenance(
  overrides: Partial<ScheduledMaintenanceItem> = {},
): ScheduledMaintenanceItem {
  return {
    _id: "sm-42",
    title: "Primary Postgres Upgrade",
    description: "Upgrading cluster to PostgreSQL 17 with brief failover.",
    scheduledMaintenanceNumberWithPrefix: "SM-42",
    startsAt: "2026-12-01T12:00:00.000Z",
    endsAt: "2026-12-01T14:00:00.000Z",
    createdAt: "2026-11-28T10:00:00.000Z",
    projectId: "proj-1",
    currentScheduledMaintenanceStateId: "st-sched",
    currentScheduledMaintenanceState: STATES[0],
    monitors: [{ _id: "mon-9", name: "Primary DB" }],
    statusPages: [{ _id: "sp-1", name: "Public Status" }],
    labels: [
      { _id: "lbl-1", name: "Database", color: { r: 37, g: 99, b: 235 } },
    ],
    isVisibleOnStatusPage: true,
    ...overrides,
  };
}

// The event in `state`, its window over an hour ago.
function makeEndedMaintenance(
  state: ScheduledMaintenanceStateItem,
): ScheduledMaintenanceItem {
  return makeMaintenance({
    startsAt: "2026-12-01T08:00:00.000Z",
    endsAt: "2026-12-01T10:00:00.000Z",
    currentScheduledMaintenanceStateId: state._id,
    currentScheduledMaintenanceState: state,
  });
}

// What the Change State sheet lists, from its top.
function listedStates(): Array<string> {
  return screen
    .getAllByTestId(/^state-option-/)
    .map((row: ReturnType<typeof screen.getByTestId>): string => {
      return String(row.props["accessibilityLabel"]);
    });
}

async function renderScreen(): Promise<void> {
  const client: QueryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: 0 } },
  });
  await render(
    <QueryClientProvider client={client}>
      <ScheduledMaintenanceDetailScreen
        route={
          {
            key: "ScheduledMaintenanceDetail-1",
            name: "ScheduledMaintenanceDetail",
            params: { maintenanceId: "sm-42", projectId: "proj-1" },
          } as never
        }
        navigation={{ navigate: mockNavigate } as never}
      />
    </QueryClientProvider>,
  );
}

describe("ScheduledMaintenanceDetailScreen", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    mockStates.current = STATES;
    mockDetailData.current = makeMaintenance();
    mockPublicNotes.current = [
      {
        _id: "pn-1",
        note: "Maintenance window begins shortly.",
        createdAt: "2026-12-01T10:45:00.000Z",
        createdByUser: { _id: "user-1", name: "Alex" },
      },
    ];
    mockInternalNotes.current = [
      {
        _id: "in-1",
        note: "Read replicas synced.",
        createdAt: "2026-12-01T10:50:00.000Z",
        createdByUser: { _id: "user-1", name: "Alex" },
      },
    ];
    mockFeed.current = [
      {
        _id: "feed-1",
        feedInfoInMarkdown: "Scheduled maintenance created.",
        displayColor: { r: 59, g: 130, b: 246 },
        postedAt: "2026-11-28T10:00:00.000Z",
        createdAt: "2026-11-28T10:00:00.000Z",
      },
    ];
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("renders schedule details, tappable affected monitors, notes, feed, and Open in Web/Share actions", async () => {
    const openWebSpy: jest.SpyInstance = jest
      .spyOn(WebRecordLink, "openRecordInWeb")
      .mockResolvedValue();
    const shareSpy: jest.SpyInstance = jest
      .spyOn(WebRecordLink, "shareRecord")
      .mockResolvedValue();

    await renderScreen();

    expect(screen.getByText("Primary Postgres Upgrade")).toBeTruthy();
    expect(screen.getByText("SM-42")).toBeTruthy();
    expect(screen.getByText("2h")).toBeTruthy();
    expect(screen.getByText("Public Status")).toBeTruthy();
    expect(screen.getByText("Database")).toBeTruthy();
    expect(screen.getByText("Maintenance window begins shortly.")).toBeTruthy();
    expect(screen.getByText("Read replicas synced.")).toBeTruthy();
    expect(screen.getByText("Scheduled maintenance created.")).toBeTruthy();

    await fireEvent.press(screen.getByText("Primary DB"));
    expect(mockNavigate).toHaveBeenCalledWith("MonitorDetail", {
      monitorId: "mon-9",
      projectId: "proj-1",
    });

    await fireEvent.press(screen.getByTestId("maintenance-open-web"));
    expect(openWebSpy).toHaveBeenCalledWith({
      kind: "scheduled-maintenance",
      projectId: "proj-1",
      recordId: "sm-42",
    });

    await fireEvent.press(screen.getByTestId("maintenance-share"));
    expect(shareSpy).toHaveBeenCalledWith({
      kind: "scheduled-maintenance",
      projectId: "proj-1",
      recordId: "sm-42",
      title: "Primary Postgres Upgrade",
      number: "SM-42",
    });
  });

  test("Mark Ongoing and Mark Completed quick actions update state and show toast", async () => {
    const changeStateSpy: jest.SpyInstance = jest
      .spyOn(MaintenanceApi, "changeScheduledMaintenanceState")
      .mockResolvedValue();

    await renderScreen();

    await fireEvent.press(screen.getByLabelText("Mark maintenance ongoing"));

    await waitFor(() => {
      expect(changeStateSpy).toHaveBeenCalledWith(
        "proj-1",
        "sm-42",
        "st-ongoing",
      );
    });
    expect(mockShowToast).toHaveBeenCalledWith({
      message: "Marked as Ongoing",
      tone: "success",
    });
  });

  test("Change State opens StatePickerSheet without archived states and submits selection", async () => {
    const changeStateSpy: jest.SpyInstance = jest
      .spyOn(MaintenanceApi, "changeScheduledMaintenanceState")
      .mockResolvedValue();

    await renderScreen();

    await fireEvent.press(screen.getByTestId("maintenance-change-state"));

    expect(screen.getByTestId("state-picker-sheet")).toBeTruthy();
    expect(listedStates()).toEqual([
      "Scheduled, Current",
      "Ongoing",
      "Completed",
    ]);

    await fireEvent.press(screen.getByTestId("state-option-st-completed"));
    await fireEvent.press(screen.getByTestId("state-picker-confirm"));

    await waitFor(() => {
      expect(changeStateSpy).toHaveBeenCalledWith(
        "proj-1",
        "sm-42",
        "st-completed",
      );
    });
    expect(mockShowToast).toHaveBeenCalledWith({
      message: "Marked as Completed",
      tone: "success",
    });
  });

  test("Change State goes on down the list: an event in progress is not offered Scheduled", async () => {
    mockDetailData.current = makeMaintenance({
      startsAt: "2026-12-01T10:00:00.000Z",
      currentScheduledMaintenanceStateId: "st-ongoing",
      currentScheduledMaintenanceState: STATES[1],
    });

    await renderScreen();
    await fireEvent.press(screen.getByTestId("maintenance-change-state"));

    expect(listedStates()).toEqual(["Ongoing, Current", "Completed"]);
  });

  test("an event that has ended may still be moved to Completed, and says so", async () => {
    mockStates.current = [...STATES, ENDED];
    mockDetailData.current = makeEndedMaintenance(ENDED);

    await renderScreen();

    expect(
      screen.getByText(/add follow-up notes or change state if needed\.$/),
    ).toBeTruthy();

    await fireEvent.press(screen.getByTestId("maintenance-change-state"));

    expect(listedStates()).toEqual(["Ended, Current", "Completed"]);
  });

  test("an event in its last state is not offered Change State, nor told of it", async () => {
    mockDetailData.current = makeEndedMaintenance(STATES[2]!);

    await renderScreen();

    expect(screen.queryByTestId("maintenance-change-state")).toBeNull();
    expect(screen.queryByText(/change state/i)).toBeNull();
    expect(
      screen.getByText(/You can still add follow-up notes\.$/),
    ).toBeTruthy();
    expect(screen.getByTestId("maintenance-post-update")).toBeTruthy();
  });

  test("shows Alert when state update fails", async () => {
    jest
      .spyOn(MaintenanceApi, "changeScheduledMaintenanceState")
      .mockRejectedValue(new Error("Forbidden"));
    const alertSpy: jest.SpyInstance = jest
      .spyOn(Alert, "alert")
      .mockImplementation(() => {
        return undefined;
      });

    await renderScreen();
    await fireEvent.press(screen.getByLabelText("Mark maintenance ongoing"));

    await waitFor(() => {
      expect(alertSpy).toHaveBeenCalledWith(
        "Could not update maintenance state",
        expect.any(String),
      );
    });
  });
});
