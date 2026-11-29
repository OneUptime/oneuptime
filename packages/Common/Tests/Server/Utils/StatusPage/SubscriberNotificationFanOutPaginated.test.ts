import StatusPageSubscriber from "../../../../Models/DatabaseModels/StatusPageSubscriber";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../../Server/Infrastructure/Redis";
import StatusPageSubscriberService from "../../../../Server/Services/StatusPageSubscriberService";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import logger from "../../../../Server/Utils/Logger";
import SubscriberNotificationFanOut from "../../../../Server/Utils/StatusPage/SubscriberNotificationFanOut";
import LIMIT_MAX from "../../../../Types/Database/LimitMax";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "b0000000-0000-4000-8000-000000000044",
);

function subscriberId(index: number): string {
  return `00000000-0000-4000-8000-${index.toString().padStart(12, "0")}`;
}

function makeSubscribers(count: number): Array<StatusPageSubscriber> {
  return Array.from({ length: count }, (_v: unknown, idx: number) => {
    const s: StatusPageSubscriber = new StatusPageSubscriber();
    s._id = subscriberId(idx + 1);
    return s;
  });
}

describe("SubscriberNotificationFanOut.forEachSubscriberPaginated", () => {
  let stored: Array<StatusPageSubscriber> = [];
  let reads: Array<{
    afterId: string | undefined;
    limit: number | undefined;
  }> = [];
  let cacheStore: Map<string, string> = new Map();

  beforeEach(() => {
    stored = [];
    reads = [];
    cacheStore = new Map();

    jest
      .spyOn(StatusPageSubscriberService, "getSubscribersByStatusPage")
      .mockImplementation((async (
        _statusPageId: ObjectID,
        _props: unknown,
        options?: { afterId?: ObjectID; limit?: number },
      ): Promise<Array<StatusPageSubscriber>> => {
        reads.push({
          afterId: options?.afterId?.toString(),
          limit: options?.limit,
        });

        const after: Array<StatusPageSubscriber> = options?.afterId
          ? stored.filter((row: StatusPageSubscriber): boolean => {
              return row._id! > options.afterId!.toString();
            })
          : stored;

        return after.slice(0, options?.limit ?? after.length);
      }) as never);

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(GlobalCache, "getString")
      .mockImplementation(async (ns: string, key: string) => {
        return cacheStore.get(`${ns}:${key}`) ?? null;
      });
    jest
      .spyOn(GlobalCache, "setString")
      .mockImplementation(async (ns: string, key: string, value: string) => {
        cacheStore.set(`${ns}:${key}`, value);
      });
    jest
      .spyOn(GlobalCache, "deleteKey")
      .mockImplementation(async (ns: string, key: string) => {
        cacheStore.delete(`${ns}:${key}`);
      });

    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest.spyOn(logger, "debug").mockImplementation((): void => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("paginates past LIMIT_MAX (10,000+) subscribers with bounded concurrency so subscriber #10,001+ is never dropped", async () => {
    stored = makeSubscribers(LIMIT_MAX + 5);
    let inFlight: number = 0;
    let peakInFlight: number = 0;
    const seen: Set<string> = new Set();

    const result: { processedCount: number; stoppedAtDeadline: boolean } =
      await SubscriberNotificationFanOut.forEachSubscriberPaginated({
        statusPageId: STATUS_PAGE_ID,
        concurrency: 8,
        subscribersPerRead: 2500,
        handler: async (sub: StatusPageSubscriber): Promise<void> => {
          inFlight++;
          peakInFlight = Math.max(peakInFlight, inFlight);
          seen.add(sub._id!);
          await Promise.resolve();
          inFlight--;
        },
      });

    expect(result.processedCount).toBe(LIMIT_MAX + 5);
    expect(result.stoppedAtDeadline).toBe(false);
    expect(seen.size).toBe(LIMIT_MAX + 5);
    expect(seen.has(subscriberId(LIMIT_MAX + 1))).toBe(true);
    expect(seen.has(subscriberId(LIMIT_MAX + 5))).toBe(true);
    expect(peakInFlight).toBeLessThanOrEqual(8);
    expect(reads.length).toBe(5);
  });

  test("checkpoints progress per batch and resumes from cursor on retry without re-notifying completed chunks", async () => {
    stored = makeSubscribers(6);
    const firstRunSeen: Array<string> = [];
    const deadline: JobDeadline = new JobDeadline();

    const firstResult: { processedCount: number; stoppedAtDeadline: boolean } =
      await SubscriberNotificationFanOut.forEachSubscriberPaginated({
        statusPageId: STATUS_PAGE_ID,
        concurrency: 1,
        subscribersPerRead: 2,
        cursorKey: "announcement:created:a1:sp1",
        deadline,
        handler: async (sub: StatusPageSubscriber): Promise<void> => {
          firstRunSeen.push(sub._id!);
          // Stop after the 3rd subscriber (mid-second batch, after batch 1 cursor was saved).
          if (firstRunSeen.length === 3) {
            deadline.end(new Error("time limit"));
          }
        },
      });

    expect(firstResult.stoppedAtDeadline).toBe(true);
    expect(firstRunSeen).toEqual([
      subscriberId(1),
      subscriberId(2),
      subscriberId(3),
    ]);
    // Cursor saved after batch 1 (subscriberId(2)).
    expect(
      cacheStore.get("subscriber-fanout-cursor:announcement:created:a1:sp1"),
    ).toBe(subscriberId(2));

    // Retry run resumes strictly after subscriberId(2) and clears cursor on completion.
    const retrySeen: Array<string> = [];
    const retryResult: { processedCount: number; stoppedAtDeadline: boolean } =
      await SubscriberNotificationFanOut.forEachSubscriberPaginated({
        statusPageId: STATUS_PAGE_ID,
        concurrency: 2,
        subscribersPerRead: 2,
        cursorKey: "announcement:created:a1:sp1",
        handler: async (sub: StatusPageSubscriber): Promise<void> => {
          retrySeen.push(sub._id!);
        },
      });

    expect(retryResult.stoppedAtDeadline).toBe(false);
    expect(retrySeen.sort()).toEqual([
      subscriberId(3),
      subscriberId(4),
      subscriberId(5),
      subscriberId(6),
    ]);
    expect(
      cacheStore.get("subscriber-fanout-cursor:announcement:created:a1:sp1"),
    ).toBeUndefined();
  });
});
