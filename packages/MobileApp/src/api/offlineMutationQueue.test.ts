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
  setOfflineMutationExecutor,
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

/*
 * What somebody did without a network must leave the phone once there is one:
 * an acknowledgement that stays behind lets the escalation go on.
 */
describe("nothing that waits is left behind", () => {
  function acknowledge(incidentId: string): OfflineMutationPayload {
    return {
      type: "incident-state-change",
      projectId: "proj-1",
      incidentId,
      incidentStateId: "st-ack",
      stateName: "Acknowledged",
    };
  }

  /** What `send` was given, in the order it went out. */
  function sentBy(send: jest.Mock): string[] {
    return send.mock.calls.map((call: unknown[]): string => {
      return (call[0] as { incidentId: string }).incidentId;
    });
  }

  function waiting(): string[] {
    return getOfflineMutationQueueSnapshot().items.map(
      (item: QueuedOfflineMutation): string => {
        return (item.payload as { incidentId: string }).incidentId;
      },
    );
  }

  async function acknowledgeWithoutNetwork(incidentId: string): Promise<void> {
    setNetworkOnline(false);
    await executeOrQueueMutation(acknowledge(incidentId), jest.fn());
  }

  /** A request that is under way until the test says how it ends. */
  interface Request {
    promise: Promise<void>;
    arrives: () => void;
    fails: (reason: Error) => void;
  }

  function request(): Request {
    let arrives: () => void = (): void => {
      return undefined;
    };
    let fails: (reason: Error) => void = (): void => {
      return undefined;
    };
    const promise: Promise<void> = new Promise<void>(
      (resolve: () => void, reject: (reason: Error) => void): void => {
        arrives = resolve;
        fails = reject;
      },
    );
    return { promise, arrives, fails };
  }

  async function untilSent(send: jest.Mock, times: number): Promise<void> {
    for (let turn: number = 0; turn < 50; turn += 1) {
      if (send.mock.calls.length >= times) {
        return;
      }
      await Promise.resolve();
    }
    throw new Error(`Sent ${send.mock.calls.length} times, not ${times}`);
  }

  let send: jest.Mock;

  beforeEach(async () => {
    await AsyncStorage.clear();
    resetOfflineMutationQueueForTesting();
    send = jest.fn().mockResolvedValue(undefined);
    setOfflineMutationExecutor(send);
  });

  afterEach(() => {
    setOfflineMutationExecutor(null);
  });

  test("a send with nothing waiting does not keep the next one back, however often", async () => {
    for (const incidentId of ["inc-1", "inc-2"]) {
      // The network comes back, and nothing waits.
      setNetworkOnline(true);
      await flushOfflineMutationQueue();

      await acknowledgeWithoutNetwork(incidentId);
      expect(waiting()).toEqual([incidentId]);

      setNetworkOnline(true);
      await flushOfflineMutationQueue();
      expect(waiting()).toEqual([]);
    }

    expect(sentBy(send)).toEqual(["inc-1", "inc-2"]);
  });

  test("a send without a network does not keep the next one back", async () => {
    await acknowledgeWithoutNetwork("inc-1");
    await flushOfflineMutationQueue();
    expect(send).not.toHaveBeenCalled();

    setNetworkOnline(true);
    await flushOfflineMutationQueue();
    expect(sentBy(send)).toEqual(["inc-1"]);
  });

  test("a send while the app is locked does not keep the next one back", async () => {
    // Until it is unlocked, the app has nothing to send with.
    setOfflineMutationExecutor(null);
    await acknowledgeWithoutNetwork("inc-1");
    setNetworkOnline(true);
    await flushOfflineMutationQueue();
    expect(waiting()).toEqual(["inc-1"]);

    setOfflineMutationExecutor(send);
    await flushOfflineMutationQueue();
    expect(sentBy(send)).toEqual(["inc-1"]);
    expect(waiting()).toEqual([]);
  });

  test("what is done while others are being sent goes out with them", async () => {
    await acknowledgeWithoutNetwork("inc-1");
    setNetworkOnline(true);
    const first: Request = request();
    send.mockReturnValueOnce(first.promise);
    const sending: Promise<void> = flushOfflineMutationQueue();
    await untilSent(send, 1);

    await acknowledgeWithoutNetwork("inc-2");
    setNetworkOnline(true);
    first.arrives();
    await sending;

    expect(sentBy(send)).toEqual(["inc-1", "inc-2"]);
    expect(waiting()).toEqual([]);
  });

  test("what is done while a send finds nothing goes out with the next one", async () => {
    const looking: Promise<void> = flushOfflineMutationQueue();
    await acknowledgeWithoutNetwork("inc-1");
    await looking;

    setNetworkOnline(true);
    await flushOfflineMutationQueue();
    expect(sentBy(send)).toEqual(["inc-1"]);
    expect(waiting()).toEqual([]);
  });

  test("a send that stops half way leaves the rest for the next one, in order and each once", async () => {
    await acknowledgeWithoutNetwork("inc-1");
    await acknowledgeWithoutNetwork("inc-2");
    await acknowledgeWithoutNetwork("inc-3");
    setNetworkOnline(true);
    send
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce(makeAxiosNetworkError());

    await flushOfflineMutationQueue();
    expect(sentBy(send)).toEqual(["inc-1", "inc-2"]);
    expect(waiting()).toEqual(["inc-2", "inc-3"]);
    const kept: string | null = await AsyncStorage.getItem(
      OFFLINE_MUTATION_QUEUE_KEY,
    );
    expect(kept).not.toContain("inc-1");
    expect(kept).toContain("inc-2");
    expect(kept).toContain("inc-3");

    send.mockClear();
    await flushOfflineMutationQueue();
    expect(sentBy(send)).toEqual(["inc-2", "inc-3"]);
    expect(waiting()).toEqual([]);
  });

  test("a request the old network lost goes out again on the new one, without a tap", async () => {
    await acknowledgeWithoutNetwork("inc-1");
    setNetworkOnline(true);
    const lost: Request = request();
    send.mockReturnValueOnce(lost.promise);
    const sending: Promise<void> = flushOfflineMutationQueue();
    await untilSent(send, 1);

    // The network goes and comes back before the request gives up.
    setNetworkOnline(false);
    setNetworkOnline(true);
    lost.fails(makeAxiosNetworkError());
    await sending;

    expect(sentBy(send)).toEqual(["inc-1", "inc-1"]);
    expect(waiting()).toEqual([]);
    expect(getOfflineMutationQueueSnapshot().waitingToRetry).toBe(false);
  });

  test("whoever signs in next does not wait for a request of the person before", async () => {
    await acknowledgeWithoutNetwork("inc-old");
    setNetworkOnline(true);
    const old: Request = request();
    send.mockReturnValueOnce(old.promise);
    const oldSending: Promise<void> = flushOfflineMutationQueue();
    await untilSent(send, 1);

    // Signed out, and the next person acknowledges without a network.
    clearOfflineMutationQueue();
    await acknowledgeWithoutNetwork("inc-new");
    setNetworkOnline(true);
    const own: Request = request();
    send.mockReturnValueOnce(own.promise);
    const sending: Promise<void> = flushOfflineMutationQueue();
    await untilSent(send, 2);

    // The old request ends, and the new one is still the only one.
    old.arrives();
    await oldSending;
    void flushOfflineMutationQueue();
    own.arrives();
    await sending;

    expect(sentBy(send)).toEqual(["inc-old", "inc-new"]);
    expect(waiting()).toEqual([]);
  });

  test.each([500, 502, 503, 504, 408, 429, 401])(
    "an answer that passes by itself, as a %s does, keeps it waiting",
    async (status: number) => {
      await acknowledgeWithoutNetwork("inc-1");
      setNetworkOnline(true);
      send.mockRejectedValue(makeAxiosServerRejection(status, "Not now."));

      await flushOfflineMutationQueue();

      expect(waiting()).toEqual(["inc-1"]);
      expect(await AsyncStorage.getItem(OFFLINE_MUTATION_QUEUE_KEY)).toContain(
        "inc-1",
      );
      expect(getOfflineMutationQueueSnapshot()).toMatchObject({
        isFlushing: false,
        waitingToRetry: true,
        lastRejection: null,
      });
    },
  );

  test.each([400, 402, 403, 404, 409, 422])(
    "an answer that does not change, as a %s, ends it and is told",
    async (status: number) => {
      await acknowledgeWithoutNetwork("inc-1");
      setNetworkOnline(true);
      send.mockRejectedValue(makeAxiosServerRejection(status, "Not ever."));

      await flushOfflineMutationQueue();

      expect(waiting()).toEqual([]);
      expect(getOfflineMutationQueueSnapshot()).toMatchObject({
        waitingToRetry: false,
        lastRejection: { label: "Incident state change to Acknowledged" },
      });
    },
  );

  describe("a day after it was done", () => {
    let clock: jest.SpyInstance;

    beforeEach(async () => {
      await acknowledgeWithoutNetwork("inc-1");
      const oneDayOn: number = Date.now() + 24 * 60 * 60 * 1000 + 1;
      clock = jest.spyOn(Date, "now").mockReturnValue(oneDayOn);
      setNetworkOnline(true);
    });

    afterEach(() => {
      clock.mockRestore();
    });

    test.each([500, 503, 408, 429])(
      "a server that still answers with a %s ends it, and that is told",
      async (status: number) => {
        send.mockRejectedValue(makeAxiosServerRejection(status, "Not now."));

        await flushOfflineMutationQueue();

        expect(waiting()).toEqual([]);
        expect(getOfflineMutationQueueSnapshot()).toMatchObject({
          waitingToRetry: false,
          lastRejection: { label: "Incident state change to Acknowledged" },
        });
      },
    );

    test.each([
      ["nobody answers", makeAxiosNetworkError()],
      [
        "nobody answers when the session is renewed",
        makeAxiosServerRejection(401, "Your session is over."),
      ],
    ])("it goes on waiting while %s", async (_why: string, err: AxiosError) => {
      send.mockRejectedValue(err);

      await flushOfflineMutationQueue();

      expect(waiting()).toEqual(["inc-1"]);
      expect(getOfflineMutationQueueSnapshot()).toMatchObject({
        waitingToRetry: true,
        lastRejection: null,
      });
    });
  });

  test("what the server chokes on holds back only what was done to the same incident", async () => {
    await acknowledgeWithoutNetwork("inc-1");
    await executeOrQueueMutation(
      {
        type: "incident-note",
        projectId: "proj-1",
        incidentId: "inc-1",
        note: "Restarted the pods",
        isPublic: false,
      },
      jest.fn(),
    );
    await acknowledgeWithoutNetwork("inc-2");
    setNetworkOnline(true);
    send.mockRejectedValueOnce(makeAxiosServerRejection(500, "Server Error"));

    await flushOfflineMutationQueue();
    expect(sentBy(send)).toEqual(["inc-1", "inc-2"]);
    expect(waiting()).toEqual(["inc-1", "inc-1"]);

    send.mockClear();
    await flushOfflineMutationQueue();
    expect(
      send.mock.calls.map((call: unknown[]): string => {
        return (call[0] as OfflineMutationPayload).type;
      }),
    ).toEqual(["incident-state-change", "incident-note"]);
    expect(waiting()).toEqual([]);
  });

  describe("without a tap, and on the same network", () => {
    beforeEach(() => {
      jest.useFakeTimers();
    });

    afterEach(() => {
      resetOfflineMutationQueueForTesting();
      jest.useRealTimers();
    });

    test.each([
      ["nobody answers", makeAxiosNetworkError()],
      [
        "the server restarts",
        makeAxiosServerRejection(503, "Service Unavailable"),
      ],
    ])(
      "it is sent again after growing pauses while %s",
      async (_why: string, reason: AxiosError) => {
        await acknowledgeWithoutNetwork("inc-1");
        setNetworkOnline(true);
        send.mockRejectedValue(reason);
        await flushOfflineMutationQueue();

        let times: number = 1;
        for (const seconds of [10, 20, 40, 60, 60]) {
          await jest.advanceTimersByTimeAsync(seconds * 1000 - 1);
          expect(send).toHaveBeenCalledTimes(times);
          times += 1;
          await jest.advanceTimersByTimeAsync(1);
          expect(send).toHaveBeenCalledTimes(times);
        }

        send.mockReset().mockResolvedValue(undefined);
        await jest.advanceTimersByTimeAsync(60 * 1000);
        expect(waiting()).toEqual([]);
        await jest.advanceTimersByTimeAsync(10 * 60 * 1000);
        expect(send).toHaveBeenCalledTimes(1);
      },
    );

    test("it is said to wait until it has gone, or somebody taps", async () => {
      await acknowledgeWithoutNetwork("inc-1");
      setNetworkOnline(true);
      const again: Request = request();
      send
        .mockRejectedValueOnce(makeAxiosNetworkError())
        .mockReturnValueOnce(again.promise);
      await flushOfflineMutationQueue();

      await jest.advanceTimersByTimeAsync(10 * 1000);
      expect(getOfflineMutationQueueSnapshot()).toMatchObject({
        isFlushing: true,
        waitingToRetry: true,
      });

      void flushOfflineMutationQueue();
      expect(getOfflineMutationQueueSnapshot()).toMatchObject({
        isFlushing: true,
        waitingToRetry: false,
      });

      again.arrives();
      await jest.advanceTimersByTimeAsync(0);
      expect(getOfflineMutationQueueSnapshot()).toMatchObject({
        items: [],
        isFlushing: false,
        waitingToRetry: false,
      });
      expect(send).toHaveBeenCalledTimes(2);
    });

    test("it is not sent any more once it is discarded, or its person signed out", async () => {
      await acknowledgeWithoutNetwork("inc-1");
      setNetworkOnline(true);
      send.mockRejectedValue(makeAxiosNetworkError());
      await flushOfflineMutationQueue();
      send.mockClear();

      clearOfflineMutationQueue();
      await jest.advanceTimersByTimeAsync(10 * 60 * 1000);

      expect(send).not.toHaveBeenCalled();
    });
  });
});
