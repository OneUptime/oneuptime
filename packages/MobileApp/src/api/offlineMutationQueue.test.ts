import AsyncStorage from "@react-native-async-storage/async-storage";
import { AxiosError, AxiosHeaders } from "axios";
import {
  clearOfflineMutationQueue,
  dismissOfflineMutationRejection,
  executeOrQueueMutation,
  flushOfflineMutationQueue,
  getOfflineMutationQueueSnapshot,
  hasPendingMutationForRecord,
  hydrateOfflineMutationQueue,
  OFFLINE_MUTATION_QUEUE_KEY,
  resetOfflineMutationQueueForTesting,
  setNetworkOnline,
  type ExecuteOrQueueResult,
  type OfflineMutationPayload,
  type OfflineMutationQueueSnapshot,
  type QueuedOfflineMutation,
} from "./offlineMutationQueue";
import { createTestQueryClient } from "../__tests__/testSupport";
import type { QueryClient } from "@tanstack/react-query";

function makeAxiosNetworkError(): AxiosError {
  return new AxiosError("Network Error", "ERR_NETWORK");
}

function makeAxiosServerRejection(status: number, message: string): AxiosError {
  return new AxiosError(
    `Request failed with status code ${status}`,
    "ERR_BAD_REQUEST",
    undefined,
    undefined,
    {
      status,
      statusText: "Forbidden",
      headers: {},
      config: { headers: new AxiosHeaders() },
      data: { error: message },
    },
  );
}

describe("offlineMutationQueue", () => {
  beforeEach(async () => {
    await AsyncStorage.clear();
    resetOfflineMutationQueueForTesting();
  });

  test("queues mutations immediately when offline and persists them to AsyncStorage", async () => {
    setNetworkOnline(false);
    const executeFn: jest.Mock = jest.fn();

    const result: ExecuteOrQueueResult = await executeOrQueueMutation(
      {
        type: "incident-state-change",
        projectId: "proj-1",
        incidentId: "inc-1",
        incidentStateId: "st-ack",
        stateName: "Acknowledged",
      },
      executeFn,
    );

    expect(result.status).toBe("queued");
    expect(executeFn).not.toHaveBeenCalled();

    const snap: OfflineMutationQueueSnapshot =
      getOfflineMutationQueueSnapshot();
    expect(snap.items).toHaveLength(1);
    expect(hasPendingMutationForRecord(snap.items, "incident", "inc-1")).toBe(
      true,
    );
    expect(hasPendingMutationForRecord(snap.items, "incident", "inc-2")).toBe(
      false,
    );

    const raw: string | null = await AsyncStorage.getItem(
      OFFLINE_MUTATION_QUEUE_KEY,
    );
    expect(raw).toContain("inc-1");
  });

  test("queues on Axios network failure while online, but rethrows HTTP server rejections immediately", async () => {
    setNetworkOnline(true);

    const queued: ExecuteOrQueueResult = await executeOrQueueMutation(
      {
        type: "incident-note",
        projectId: "proj-1",
        incidentId: "inc-2",
        note: "Restarted pods in tunnel",
        isPublic: false,
      },
      async () => {
        throw makeAxiosNetworkError();
      },
    );

    expect(queued.status).toBe("queued");
    expect(getOfflineMutationQueueSnapshot().items).toHaveLength(1);

    await expect(
      executeOrQueueMutation(
        {
          type: "alert-note",
          projectId: "proj-1",
          alertId: "alert-1",
          note: "Forbidden note",
        },
        async () => {
          throw makeAxiosServerRejection(403, "You do not have permission.");
        },
      ),
    ).rejects.toThrow();

    // Server rejection must NOT be queued.
    expect(getOfflineMutationQueueSnapshot().items).toHaveLength(1);
  });

  test("hydrates across restarts and flushes queued mutations FIFO on reconnect", async () => {
    setNetworkOnline(false);

    await executeOrQueueMutation(
      {
        type: "incident-state-change",
        projectId: "proj-1",
        incidentId: "inc-10",
        incidentStateId: "st-ack",
        stateName: "Acknowledged",
      },
      async () => {
        return undefined;
      },
    );
    await executeOrQueueMutation(
      {
        type: "incident-note",
        projectId: "proj-1",
        incidentId: "inc-10",
        note: "Investigating load balancer",
        isPublic: true,
        notifySubscribers: true,
      },
      async () => {
        return undefined;
      },
    );

    // Simulate OS restart: wipe in-memory state while keeping AsyncStorage intact.
    resetOfflineMutationQueueForTesting();
    const hydrated: QueuedOfflineMutation[] =
      await hydrateOfflineMutationQueue();
    expect(hydrated).toHaveLength(2);

    const executedOrder: string[] = [];
    const client: QueryClient = createTestQueryClient();
    client.setQueryData(["incidents"], []);

    setNetworkOnline(true);
    await flushOfflineMutationQueue({
      queryClient: client,
      executor: async (payload: OfflineMutationPayload) => {
        executedOrder.push(payload.type);
      },
    });

    expect(executedOrder).toEqual(["incident-state-change", "incident-note"]);
    expect(getOfflineMutationQueueSnapshot().items).toHaveLength(0);
    expect(await AsyncStorage.getItem(OFFLINE_MUTATION_QUEUE_KEY)).toBeNull();
  });

  test("drops a server-rejected queued mutation, surfaces a friendly error notice, and continues flushing remaining items", async () => {
    setNetworkOnline(false);

    await executeOrQueueMutation(
      {
        type: "alert-state-change",
        projectId: "proj-1",
        alertId: "alert-bad",
        alertStateId: "st-ack",
        stateName: "Acknowledged",
      },
      async () => {
        return undefined;
      },
    );
    await executeOrQueueMutation(
      {
        type: "alert-note",
        projectId: "proj-1",
        alertId: "alert-good",
        note: "Still syncs!",
      },
      async () => {
        return undefined;
      },
    );

    const syncedIds: string[] = [];
    setNetworkOnline(true);
    await flushOfflineMutationQueue({
      executor: async (payload: OfflineMutationPayload) => {
        if (payload.type === "alert-state-change") {
          throw makeAxiosServerRejection(
            403,
            "You do not have permission to edit alerts.",
          );
        }
        if (payload.type === "alert-note") {
          syncedIds.push(payload.alertId);
        }
      },
    });

    expect(syncedIds).toEqual(["alert-good"]);
    const snap: OfflineMutationQueueSnapshot =
      getOfflineMutationQueueSnapshot();
    expect(snap.items).toHaveLength(0);
    expect(snap.lastRejection?.message).toContain(
      "You do not have permission to edit alerts.",
    );

    dismissOfflineMutationRejection();
    expect(getOfflineMutationQueueSnapshot().lastRejection).toBeNull();
  });

  test("clearOfflineMutationQueue wipes both memory and disk storage", async () => {
    setNetworkOnline(false);
    await executeOrQueueMutation(
      {
        type: "incident-state-change",
        projectId: "proj-1",
        incidentId: "inc-secret",
        incidentStateId: "st-ack",
        stateName: "Acknowledged",
      },
      async () => {
        return undefined;
      },
    );

    clearOfflineMutationQueue();
    expect(getOfflineMutationQueueSnapshot().items).toHaveLength(0);
    expect(await AsyncStorage.getItem(OFFLINE_MUTATION_QUEUE_KEY)).toBeNull();
  });
});
