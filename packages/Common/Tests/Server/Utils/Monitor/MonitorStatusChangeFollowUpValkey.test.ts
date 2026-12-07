/*
 * A monitor's status follow-up line (MonitorStatusChangeFollowUp, #12321)
 * against a real Valkey: what the line depends on Valkey for - a sorted set
 * read back in the order its status changes start, whatever order they were
 * queued in; the line's expiry; a line that is gone once its last status
 * change is taken out; ZADD and EXPIRE in one MULTI. The in-memory stand-in
 * the other suites use (FakeFollowUpLineRedis) is held to the same here.
 *
 * Runs against the Valkey the Common suites use (TestRedisOptions; CI's
 * test-setup.sh starts it on localhost:6310), or the one
 * MONITOR_STATUS_FOLLOW_UP_TEST_REDIS_URL names, such as a disposable one:
 *
 *   docker run -d --rm -p 16321:6379 valkey/valkey:9.1-alpine
 *   MONITOR_STATUS_FOLLOW_UP_TEST_REDIS_URL=redis://localhost:16321
 *
 * Every monitor is new to each test, and its line is deleted after it. The
 * queue is a spy: BullMQ's deduplication is BullMQ's.
 */

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import Queue from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import MonitorStatusChangeFollowUp from "../../../../Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import ObjectID from "../../../../Types/ObjectID";
import {
  TestRedisClient,
  connectTestRedis,
} from "../../TestingUtils/Redis/TestRedisClient";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "@jest/globals";

let client: TestRedisClient;
let monitorId: ObjectID;
let addJob: jest.SpyInstance;

const MINUTE_MS: number = 60 * 1000;
const STARTS_AT: Date = new Date("2026-12-03T10:00:00.000Z");

function startsAt(minutesAfter: number): Date {
  return new Date(STARTS_AT.getTime() + minutesAfter * MINUTE_MS);
}

function queueInEvaluation(
  statusChangeId: ObjectID,
  at: Date,
): Promise<boolean> {
  return MonitorStatusChangeFollowUp.runInEvaluation(() => {
    return MonitorStatusChangeFollowUp.queue({
      statusChangeId: statusChangeId,
      monitorId: monitorId,
      startsAt: at,
    });
  });
}

async function line(): Promise<Array<string>> {
  return (await MonitorStatusChangeFollowUp.getFirstInLine(monitorId, 100)).map(
    (id: ObjectID): string => {
      return id.toString();
    },
  );
}

beforeAll(async () => {
  client = await connectTestRedis(
    process.env["MONITOR_STATUS_FOLLOW_UP_TEST_REDIS_URL"],
  );
});

beforeEach(() => {
  monitorId = ObjectID.generate();

  jest.spyOn(Redis, "getClient").mockReturnValue(client as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);
});

afterEach(async () => {
  jest.restoreAllMocks();
  await client.del(MonitorStatusChangeFollowUp.getLineKey(monitorId));
});

afterAll(async () => {
  await client.quit();
});

describe("MonitorStatusChangeFollowUp on Valkey", () => {
  it("reads the line back earliest status change first, whatever order they were queued in", async () => {
    const first: ObjectID = ObjectID.generate();
    const second: ObjectID = ObjectID.generate();
    const third: ObjectID = ObjectID.generate();

    expect(await queueInEvaluation(third, startsAt(2))).toBe(true);
    expect(await queueInEvaluation(first, startsAt(0))).toBe(true);
    expect(await queueInEvaluation(second, startsAt(1))).toBe(true);

    expect(await line()).toEqual([
      first.toString(),
      second.toString(),
      third.toString(),
    ]);

    // The job reads the first only.
    expect(
      (await MonitorStatusChangeFollowUp.getFirstInLine(monitorId)).map(
        (id: ObjectID): string => {
          return id.toString();
        },
      ),
    ).toEqual([first.toString()]);

    expect(addJob).toHaveBeenCalledTimes(3);
  });

  it("keeps the line for a day at most, from the last status change queued", async () => {
    await queueInEvaluation(ObjectID.generate(), startsAt(0));

    const ttlMs: number = await client.pttl(
      MonitorStatusChangeFollowUp.getLineKey(monitorId),
    );

    expect(ttlMs).toBeGreaterThan(24 * 60 * MINUTE_MS - MINUTE_MS);
    expect(ttlMs).toBeLessThanOrEqual(24 * 60 * MINUTE_MS);
  });

  it("holds a status change queued twice once, at its place", async () => {
    const statusChangeId: ObjectID = ObjectID.generate();
    const later: ObjectID = ObjectID.generate();

    await queueInEvaluation(statusChangeId, startsAt(0));
    await queueInEvaluation(later, startsAt(1));
    await queueInEvaluation(statusChangeId, startsAt(0));

    expect(await line()).toEqual([statusChangeId.toString(), later.toString()]);
  });

  it("is gone once its last status change is taken out", async () => {
    const first: ObjectID = ObjectID.generate();
    const second: ObjectID = ObjectID.generate();

    await queueInEvaluation(first, startsAt(0));
    await queueInEvaluation(second, startsAt(1));

    await MonitorStatusChangeFollowUp.remove(monitorId, first);

    expect(await line()).toEqual([second.toString()]);
    expect(await MonitorStatusChangeFollowUp.hasWaiting(monitorId)).toBe(true);

    await MonitorStatusChangeFollowUp.remove(monitorId, second);

    expect(await MonitorStatusChangeFollowUp.hasWaiting(monitorId)).toBe(false);
    expect(
      await client.exists(MonitorStatusChangeFollowUp.getLineKey(monitorId)),
    ).toBe(0);

    // Taking out one that is not there is nothing.
    await MonitorStatusChangeFollowUp.remove(monitorId, first);
  });

  it("writes nothing for a status change made elsewhere when the monitor has no line, and puts one behind those waiting when it has", async () => {
    const elsewhere: ObjectID = ObjectID.generate();

    expect(
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: elsewhere,
        monitorId: monitorId,
        startsAt: startsAt(0),
      }),
    ).toBe(false);
    expect(
      await client.exists(MonitorStatusChangeFollowUp.getLineKey(monitorId)),
    ).toBe(0);
    expect(addJob).not.toHaveBeenCalled();

    const evaluated: ObjectID = ObjectID.generate();
    await queueInEvaluation(evaluated, startsAt(1));

    expect(
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: elsewhere,
        monitorId: monitorId,
        startsAt: startsAt(2),
      }),
    ).toBe(true);

    expect(await line()).toEqual([evaluated.toString(), elsewhere.toString()]);
  });

  it("takes a status change back out when its job cannot be queued", async () => {
    addJob.mockRejectedValue(new Error("queue unavailable"));

    expect(await queueInEvaluation(ObjectID.generate(), startsAt(0))).toBe(
      false,
    );
    expect(
      await client.exists(MonitorStatusChangeFollowUp.getLineKey(monitorId)),
    ).toBe(0);
  });
});
