import apiClient from "./client";
import {
  changeScheduledMaintenanceState,
  createScheduledMaintenanceInternalNote,
  createScheduledMaintenancePublicNote,
  deleteScheduledMaintenanceInternalNote,
  deleteScheduledMaintenancePublicNote,
  describeMaintenanceTiming,
  fetchActiveScheduledMaintenanceSummary,
  fetchScheduledMaintenanceById,
  fetchScheduledMaintenanceFeed,
  fetchScheduledMaintenanceInternalNotes,
  fetchScheduledMaintenancePublicNotes,
  fetchScheduledMaintenances,
  fetchScheduledMaintenanceStates,
  formatMaintenanceNumber,
  getCompletedMaintenanceState,
  getOngoingMaintenanceState,
  getScheduledMaintenancePhase,
  updateScheduledMaintenanceInternalNote,
  updateScheduledMaintenancePublicNote,
  type ScheduledMaintenanceItem,
  type ScheduledMaintenanceStateItem,
  type ScheduledMaintenanceSummary,
} from "./scheduledMaintenance";
import type { ListResponse } from "./types";

jest.mock("./client", () => {
  return {
    __esModule: true,
    default: {
      post: jest.fn(),
      put: jest.fn(),
      delete: jest.fn(),
    },
  };
});

const mockedPost: jest.Mock = apiClient.post as unknown as jest.Mock;
const mockedPut: jest.Mock = apiClient.put as unknown as jest.Mock;
const mockedDelete: jest.Mock = apiClient.delete as unknown as jest.Mock;

const SCHEDULED_STATE: ScheduledMaintenanceStateItem = {
  _id: "state-scheduled",
  name: "Scheduled",
  color: { r: 245, g: 158, b: 11 },
  order: 1,
  isScheduledState: true,
  isOngoingState: false,
  isEndedState: false,
  isResolvedState: false,
};

const ONGOING_STATE: ScheduledMaintenanceStateItem = {
  _id: "state-ongoing",
  name: "Ongoing",
  color: { r: 59, g: 130, b: 246 },
  order: 2,
  isScheduledState: false,
  isOngoingState: true,
  isEndedState: false,
  isResolvedState: false,
};

const ENDED_STATE: ScheduledMaintenanceStateItem = {
  _id: "state-ended",
  name: "Ended",
  color: { r: 16, g: 185, b: 129 },
  order: 3,
  isScheduledState: false,
  isOngoingState: false,
  isEndedState: true,
  isResolvedState: false,
};

const COMPLETED_STATE: ScheduledMaintenanceStateItem = {
  _id: "state-completed",
  name: "Completed",
  color: { r: 16, g: 185, b: 129 },
  order: 4,
  isScheduledState: false,
  isOngoingState: false,
  isEndedState: false,
  isResolvedState: true,
};

const ALL_STATES: ScheduledMaintenanceStateItem[] = [
  SCHEDULED_STATE,
  ONGOING_STATE,
  ENDED_STATE,
  COMPLETED_STATE,
];

function makeEvent(
  overrides: Partial<ScheduledMaintenanceItem> = {},
): ScheduledMaintenanceItem {
  return {
    _id: "sm-1",
    title: "Primary DB Upgrade",
    scheduledMaintenanceNumber: 12,
    scheduledMaintenanceNumberWithPrefix: "SM-12",
    startsAt: "2026-12-01T10:00:00.000Z",
    endsAt: "2026-12-01T12:00:00.000Z",
    createdAt: "2026-11-29T10:00:00.000Z",
    projectId: "proj-1",
    currentScheduledMaintenanceStateId: ONGOING_STATE._id,
    currentScheduledMaintenanceState: ONGOING_STATE,
    monitors: [{ _id: "mon-1", name: "Checkout API" }],
    ...overrides,
  };
}

function axiosErrorWithStatus(status: number): Error {
  const err: Error & {
    isAxiosError?: boolean;
    response?: { status: number };
  } = new Error(`Request failed with status ${status}`);
  err.isAxiosError = true;
  err.response = { status };
  return err;
}

describe("scheduledMaintenance helpers", () => {
  const now: number = Date.parse("2026-12-01T11:00:00.000Z");

  test("getScheduledMaintenancePhase prioritizes state flags over clock", () => {
    expect(
      getScheduledMaintenancePhase(
        makeEvent({
          currentScheduledMaintenanceState: SCHEDULED_STATE,
          currentScheduledMaintenanceStateId: SCHEDULED_STATE._id,
        }),
        ALL_STATES,
        now,
      ),
    ).toBe("scheduled");

    expect(
      getScheduledMaintenancePhase(
        makeEvent({
          currentScheduledMaintenanceState: ONGOING_STATE,
          currentScheduledMaintenanceStateId: ONGOING_STATE._id,
        }),
        ALL_STATES,
        now,
      ),
    ).toBe("ongoing");

    expect(
      getScheduledMaintenancePhase(
        makeEvent({
          currentScheduledMaintenanceState: ENDED_STATE,
          currentScheduledMaintenanceStateId: ENDED_STATE._id,
        }),
        ALL_STATES,
        now,
      ),
    ).toBe("ended");

    expect(
      getScheduledMaintenancePhase(
        makeEvent({
          currentScheduledMaintenanceState: COMPLETED_STATE,
          currentScheduledMaintenanceStateId: COMPLETED_STATE._id,
        }),
        ALL_STATES,
        now,
      ),
    ).toBe("ended");
  });

  test("getScheduledMaintenancePhase classifies custom states by their place in the project list", () => {
    const confirmed: ScheduledMaintenanceStateItem = {
      _id: "state-confirmed",
      name: "Confirmed",
      color: { r: 245, g: 158, b: 11 },
      order: 1.5,
    };
    const verifying: ScheduledMaintenanceStateItem = {
      _id: "state-verifying",
      name: "Verifying",
      color: { r: 59, g: 130, b: 246 },
      order: 2.5,
    };
    const reviewing: ScheduledMaintenanceStateItem = {
      _id: "state-reviewing",
      name: "Reviewing",
      color: { r: 16, g: 185, b: 129 },
      order: 3.5,
    };
    const customStates: ScheduledMaintenanceStateItem[] = [
      COMPLETED_STATE,
      reviewing,
      ENDED_STATE,
      verifying,
      ONGOING_STATE,
      confirmed,
      SCHEDULED_STATE,
    ];

    // Confirmed sits before Ongoing, so it stays "scheduled" even after startsAt.
    expect(
      getScheduledMaintenancePhase(
        makeEvent({
          currentScheduledMaintenanceState: confirmed,
          currentScheduledMaintenanceStateId: confirmed._id,
        }),
        customStates,
        now,
      ),
    ).toBe("scheduled");

    // Verifying sits between Ongoing and Ended -> "ongoing".
    expect(
      getScheduledMaintenancePhase(
        makeEvent({
          currentScheduledMaintenanceState: verifying,
          currentScheduledMaintenanceStateId: verifying._id,
        }),
        customStates,
        now,
      ),
    ).toBe("ongoing");

    // Reviewing sits between Ended and Completed -> "ended".
    expect(
      getScheduledMaintenancePhase(
        makeEvent({
          currentScheduledMaintenanceState: reviewing,
          currentScheduledMaintenanceStateId: reviewing._id,
        }),
        customStates,
        now,
      ),
    ).toBe("ended");
  });

  test("getScheduledMaintenancePhase falls back to startsAt/endsAt when state is absent", () => {
    expect(
      getScheduledMaintenancePhase(
        makeEvent({
          currentScheduledMaintenanceState: undefined,
          currentScheduledMaintenanceStateId: undefined,
          startsAt: "2026-12-01T13:00:00.000Z",
          endsAt: "2026-12-01T14:00:00.000Z",
        }),
        [],
        now,
      ),
    ).toBe("scheduled");

    expect(
      getScheduledMaintenancePhase(
        makeEvent({
          currentScheduledMaintenanceState: undefined,
          currentScheduledMaintenanceStateId: undefined,
          startsAt: "2026-12-01T10:00:00.000Z",
          endsAt: "2026-12-01T12:00:00.000Z",
        }),
        [],
        now,
      ),
    ).toBe("ongoing");

    expect(
      getScheduledMaintenancePhase(
        makeEvent({
          currentScheduledMaintenanceState: undefined,
          currentScheduledMaintenanceStateId: undefined,
          startsAt: "2026-12-01T08:00:00.000Z",
          endsAt: "2026-12-01T09:00:00.000Z",
        }),
        [],
        now,
      ),
    ).toBe("ended");
  });

  test("selects ongoing and completed states while skipping archived ones", () => {
    const archivedCompleted: ScheduledMaintenanceStateItem = {
      ...COMPLETED_STATE,
      _id: "state-old-completed",
      isArchived: true,
    };
    expect(getOngoingMaintenanceState(ALL_STATES)?._id).toBe(ONGOING_STATE._id);
    expect(
      getCompletedMaintenanceState([
        archivedCompleted,
        ENDED_STATE,
        COMPLETED_STATE,
      ])?._id,
    ).toBe(COMPLETED_STATE._id);
    expect(
      getCompletedMaintenanceState([
        SCHEDULED_STATE,
        ONGOING_STATE,
        ENDED_STATE,
      ])?._id,
    ).toBe(ENDED_STATE._id);
  });

  test("formats maintenance number and timing labels", () => {
    expect(formatMaintenanceNumber(makeEvent())).toBe("SM-12");
    expect(
      formatMaintenanceNumber(
        makeEvent({ scheduledMaintenanceNumberWithPrefix: undefined }),
      ),
    ).toBe("#12");
    expect(
      describeMaintenanceTiming(
        "ongoing",
        "2026-12-01T10:00:00.000Z",
        "2026-12-01T12:00:00.000Z",
        now,
      ),
    ).toBe("Ends in 1h");
    expect(
      describeMaintenanceTiming(
        "scheduled",
        "2026-12-01T13:30:00.000Z",
        "2026-12-01T15:00:00.000Z",
        now,
      ),
    ).toBe("Starts in 2h 30m");
    expect(
      describeMaintenanceTiming(
        "ended",
        "2026-12-01T08:00:00.000Z",
        "2026-12-01T09:00:00.000Z",
        now,
      ),
    ).toBe("Ended 2h ago");
  });
});

describe("scheduledMaintenance API", () => {
  beforeEach(() => {
    jest.clearAllMocks();
  });

  test("fetchScheduledMaintenanceStates retries without isArchived on 400 refused select", async () => {
    mockedPost
      .mockRejectedValueOnce(axiosErrorWithStatus(400))
      .mockResolvedValueOnce({ data: { data: ALL_STATES } });

    const result: ScheduledMaintenanceStateItem[] =
      await fetchScheduledMaintenanceStates("proj-1");

    expect(result).toHaveLength(4);
    expect(mockedPost).toHaveBeenCalledTimes(2);
    expect(mockedPost.mock.calls[0][1].select.isArchived).toBe(true);
    expect(mockedPost.mock.calls[1][1].select.isArchived).toBeUndefined();
  });

  test("fetchScheduledMaintenances retries without scheduledMaintenanceNumberWithPrefix on 400", async () => {
    const item: ScheduledMaintenanceItem = makeEvent();
    mockedPost
      .mockRejectedValueOnce(axiosErrorWithStatus(400))
      .mockResolvedValueOnce({
        data: { data: [item], count: 1, skip: 0, limit: 100 },
      });

    const result: ListResponse<ScheduledMaintenanceItem> =
      await fetchScheduledMaintenances("proj-1");

    expect(result.data).toEqual([item]);
    expect(result.count).toBe(1);
    expect(mockedPost).toHaveBeenCalledTimes(2);
    expect(
      mockedPost.mock.calls[0][1].select.scheduledMaintenanceNumberWithPrefix,
    ).toBe(true);
    expect(
      mockedPost.mock.calls[1][1].select.scheduledMaintenanceNumberWithPrefix,
    ).toBeUndefined();
  });

  test("fetchScheduledMaintenanceById resolves null when no event is found", async () => {
    mockedPost.mockResolvedValueOnce({ data: { data: [] } });

    const result: ScheduledMaintenanceItem | null =
      await fetchScheduledMaintenanceById("proj-1", "missing");

    expect(result).toBeNull();
  });

  test("fetchActiveScheduledMaintenanceSummary counts ongoing and upcoming and ignores ended", async () => {
    mockedPost
      .mockResolvedValueOnce({ data: { data: ALL_STATES } })
      .mockResolvedValueOnce({
        data: {
          data: [
            makeEvent({
              _id: "sm-1",
              currentScheduledMaintenanceState: ONGOING_STATE,
              currentScheduledMaintenanceStateId: ONGOING_STATE._id,
            }),
            makeEvent({
              _id: "sm-2",
              currentScheduledMaintenanceState: SCHEDULED_STATE,
              currentScheduledMaintenanceStateId: SCHEDULED_STATE._id,
            }),
            makeEvent({
              _id: "sm-3",
              currentScheduledMaintenanceState: SCHEDULED_STATE,
              currentScheduledMaintenanceStateId: SCHEDULED_STATE._id,
            }),
            makeEvent({
              _id: "sm-4",
              currentScheduledMaintenanceState: COMPLETED_STATE,
              currentScheduledMaintenanceStateId: COMPLETED_STATE._id,
            }),
          ],
          count: 4,
        },
      });

    const summary: ScheduledMaintenanceSummary =
      await fetchActiveScheduledMaintenanceSummary("proj-1");

    expect(summary).toEqual({
      ongoingCount: 1,
      upcomingCount: 2,
      totalActiveCount: 3,
      available: true,
    });
  });

  test.each([403, 404, 422])(
    "fetchActiveScheduledMaintenanceSummary degrades cleanly to available: false on HTTP %i",
    async (status: number) => {
      mockedPost.mockRejectedValue(axiosErrorWithStatus(status));

      const summary: ScheduledMaintenanceSummary =
        await fetchActiveScheduledMaintenanceSummary("proj-1");

      expect(summary).toEqual({
        ongoingCount: 0,
        upcomingCount: 0,
        totalActiveCount: 0,
        available: false,
      });
    },
  );

  test("changeScheduledMaintenanceState posts state timeline with tenant header", async () => {
    mockedPost.mockResolvedValueOnce({ data: {} });

    await changeScheduledMaintenanceState("proj-1", "sm-1", "state-ongoing");

    expect(mockedPost).toHaveBeenCalledWith(
      "/api/scheduled-maintenance-state-timeline",
      {
        data: {
          projectId: "proj-1",
          scheduledMaintenanceId: "sm-1",
          scheduledMaintenanceStateId: "state-ongoing",
          shouldStatusPageSubscribersBeNotified: true,
        },
      },
      { headers: { tenantid: "proj-1" } },
    );
  });

  test("public and internal note CRUD and feed calls target the scheduled maintenance routes", async () => {
    mockedPost.mockResolvedValue({ data: { data: [] } });
    mockedPut.mockResolvedValue({ data: {} });
    mockedDelete.mockResolvedValue({ data: {} });

    await fetchScheduledMaintenancePublicNotes("proj-1", "sm-1");
    await createScheduledMaintenancePublicNote(
      "proj-1",
      "sm-1",
      "Starting now",
      {
        notifySubscribers: false,
      },
    );
    await updateScheduledMaintenancePublicNote("proj-1", "pn-1", "Updated");
    await deleteScheduledMaintenancePublicNote("proj-1", "pn-1");

    await fetchScheduledMaintenanceInternalNotes("proj-1", "sm-1");
    await createScheduledMaintenanceInternalNote(
      "proj-1",
      "sm-1",
      "Checked replicas",
    );
    await updateScheduledMaintenanceInternalNote(
      "proj-1",
      "in-1",
      "Checked twice",
    );
    await deleteScheduledMaintenanceInternalNote("proj-1", "in-1");

    await fetchScheduledMaintenanceFeed("proj-1", "sm-1");

    expect(mockedPost).toHaveBeenCalledWith(
      "/api/scheduled-maintenance-public-note",
      {
        data: {
          projectId: "proj-1",
          scheduledMaintenanceId: "sm-1",
          note: "Starting now",
          shouldStatusPageSubscribersBeNotifiedOnNoteCreated: false,
        },
      },
      { headers: { tenantid: "proj-1" } },
    );
    expect(mockedPut).toHaveBeenCalledWith(
      "/api/scheduled-maintenance-public-note/pn-1",
      { data: { note: "Updated" } },
      { headers: { tenantid: "proj-1" } },
    );
    expect(mockedDelete).toHaveBeenCalledWith(
      "/api/scheduled-maintenance-public-note/pn-1",
      { headers: { tenantid: "proj-1" } },
    );
    expect(mockedPost).toHaveBeenCalledWith(
      "/api/scheduled-maintenance-internal-note",
      {
        data: {
          projectId: "proj-1",
          scheduledMaintenanceId: "sm-1",
          note: "Checked replicas",
        },
      },
      { headers: { tenantid: "proj-1" } },
    );
    expect(mockedPut).toHaveBeenCalledWith(
      "/api/scheduled-maintenance-internal-note/in-1",
      { data: { note: "Checked twice" } },
      { headers: { tenantid: "proj-1" } },
    );
    expect(mockedDelete).toHaveBeenCalledWith(
      "/api/scheduled-maintenance-internal-note/in-1",
      { headers: { tenantid: "proj-1" } },
    );
    expect(mockedPost).toHaveBeenCalledWith(
      "/api/scheduled-maintenance-feed/get-list",
      expect.objectContaining({
        query: { scheduledMaintenanceId: "sm-1" },
      }),
      { headers: { tenantid: "proj-1" } },
    );
  });
});
