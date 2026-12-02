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

  test("queues incident and alert episode mutations and invalidates matching timeline and page keys", async () => {
    setNetworkOnline(false);

    await executeOrQueueMutation(
      {
        type: "incident-episode-state-change",
        projectId: "proj-1",
        episodeId: "iep-1",
        incidentStateId: "st-ack",
        stateName: "Acknowledged",
      },
      async () => {
        return undefined;
      },
    );
    await executeOrQueueMutation(
      {
        type: "alert-episode-note",
        projectId: "proj-1",
        episodeId: "aep-1",
        note: "Correlated alert spike",
      },
      async () => {
        return undefined;
      },
    );
    await executeOrQueueMutation(
      {
        type: "incident-state-change",
        projectId: "proj-1",
        incidentId: "inc-99",
        incidentStateId: "st-ack",
        stateName: "Acknowledged",
      },
      async () => {
        return undefined;
      },
    );

    const snap: OfflineMutationQueueSnapshot =
      getOfflineMutationQueueSnapshot();
    expect(
      hasPendingMutationForRecord(snap.items, "incident-episode", "iep-1"),
    ).toBe(true);
    expect(
      hasPendingMutationForRecord(snap.items, "alert-episode", "aep-1"),
    ).toBe(true);

    const client: QueryClient = createTestQueryClient();
    const invalidateSpy: jest.SpyInstance = jest.spyOn(
      client,
      "invalidateQueries",
    );

    setNetworkOnline(true);
    await flushOfflineMutationQueue({
      queryClient: client,
      executor: async () => {
        return undefined;
      },
    });

    const invalidatedKeys: unknown[] = invalidateSpy.mock.calls.map(
      (call: unknown[]) => {
        return (call[0] as { queryKey?: unknown })?.queryKey;
      },
    );
    expect(invalidatedKeys).toContainEqual([
      "incident-state-timeline",
      "proj-1",
      "inc-99",
    ]);
    expect(invalidatedKeys).toContainEqual([
      "incident-episode-state-timeline",
      "proj-1",
      "iep-1",
    ]);
    expect(invalidatedKeys).toContainEqual([
      "alert-episode-notes",
      "proj-1",
      "aep-1",
    ]);
    expect(invalidatedKeys).toContainEqual(["on-call-pass-on"]);
    expect(invalidatedKeys).toContainEqual(["oncall", "my-pages"]);
  });

  test("marks waitingToRetry when online flush hits a network error, and clears once retried", async () => {
    setNetworkOnline(false);
    await executeOrQueueMutation(
      {
        type: "incident-state-change",
        projectId: "proj-1",
        incidentId: "inc-retry",
        incidentStateId: "st-ack",
        stateName: "Acknowledged",
      },
      async () => {
        return undefined;
      },
    );

    setNetworkOnline(true);
    await flushOfflineMutationQueue({
      executor: async () => {
        throw makeAxiosNetworkError();
      },
    });

    expect(getOfflineMutationQueueSnapshot().waitingToRetry).toBe(true);
    expect(getOfflineMutationQueueSnapshot().items).toHaveLength(1);

    await flushOfflineMutationQueue({
      executor: async () => {
        return undefined;
      },
    });

    expect(getOfflineMutationQueueSnapshot().waitingToRetry).toBe(false);
    expect(getOfflineMutationQueueSnapshot().items).toHaveLength(0);
  });

  test("clearing the queue during an in-flight flush does not drop a newer user's queued item", async () => {
    setNetworkOnline(false);
    await executeOrQueueMutation(
      {
        type: "incident-state-change",
        projectId: "proj-1",
        incidentId: "inc-old",
        incidentStateId: "st-ack",
        stateName: "Acknowledged",
      },
      async () => {
        return undefined;
      },
    );

    let finishOldFlush: () => void = (): void => {
      return undefined;
    };
    const oldFlushGate: Promise<void> = new Promise<void>(
      (resolve: () => void): void => {
        finishOldFlush = resolve;
      },
    );

    setNetworkOnline(true);
    const flushing: Promise<void> = flushOfflineMutationQueue({
      executor: async () => {
        await oldFlushGate;
      },
    });

    // User A signs out mid-flush; User B queues a new item offline.
    clearOfflineMutationQueue();
    setNetworkOnline(false);
    await executeOrQueueMutation(
      {
        type: "alert-note",
        projectId: "proj-2",
        alertId: "alert-new",
        note: "User B note",
      },
      async () => {
        return undefined;
      },
    );

    finishOldFlush();
    await flushing;

    const snap: OfflineMutationQueueSnapshot =
      getOfflineMutationQueueSnapshot();
    expect(snap.items).toHaveLength(1);
    expect(snap.items[0]?.payload.type).toBe("alert-note");
  });
});
