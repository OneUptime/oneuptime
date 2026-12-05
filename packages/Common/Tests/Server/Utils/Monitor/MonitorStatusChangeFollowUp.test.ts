/*
 * A monitor's status follow-up line (MonitorStatusChangeFollowUp, #12321):
 * a status change made while a result is evaluated waits in its monitor's
 * line, in Valkey, for the monitor's follow-up job - the bridge and the feed
 * item with its Slack/Teams post are not run while the evaluation holds the
 * monitor's lock.
 *
 * Valkey is an in-memory stand-in (FakeFollowUpLineRedis) and the queue a
 * spy; MonitorStatusChangeFollowUpValkey.test.ts runs the line against a
 * real Valkey.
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

import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import MonitorStatusChangeFollowUp, {
  MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB,
} from "../../../../Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import ObjectID from "../../../../Types/ObjectID";
import FakeFollowUpLineRedis from "../../TestingUtils/Redis/FakeFollowUpLineRedis";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const FIRST_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const SECOND_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);

const LINE_KEY: string = `monitor-status-follow-up:line:${MONITOR_ID.toString()}`;

const EARLIER: Date = new Date("2026-12-03T10:00:00.000Z");
const LATER: Date = new Date("2026-12-03T10:00:30.000Z");

let valkey: FakeFollowUpLineRedis;
let isConnected: boolean;
let addJob: jest.SpyInstance;

function inEvaluation<T>(work: () => Promise<T>): Promise<T> {
  return MonitorStatusChangeFollowUp.runInEvaluation(work);
}

beforeEach(() => {
  valkey = new FakeFollowUpLineRedis();
  isConnected = true;

  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
    return valkey as unknown as ClientType;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return isConnected;
  });

  addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("MonitorStatusChangeFollowUp - the evaluation it is made in", () => {
  it("knows whether work runs in a result's evaluation", async () => {
    expect(MonitorStatusChangeFollowUp.isInEvaluation()).toBe(false);

    const seenInside: boolean = await inEvaluation(async () => {
      return MonitorStatusChangeFollowUp.isInEvaluation();
    });

    expect(seenInside).toBe(true);
    expect(MonitorStatusChangeFollowUp.isInEvaluation()).toBe(false);
  });

  it("counts work the evaluation started and did not wait for as part of it", async () => {
    let finishBackgroundWork: () => void = () => {};
    const backgroundWorkMayFinish: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        finishBackgroundWork = resolve;
      },
    );

    let background: Promise<boolean> = Promise.resolve(false);

    await inEvaluation(async () => {
      // An incident's create chain, say: started, not awaited.
      background = backgroundWorkMayFinish.then((): boolean => {
        return MonitorStatusChangeFollowUp.isInEvaluation();
      });
    });

    finishBackgroundWork();

    expect(await background).toBe(true);
  });

  it("returns what the evaluation returns, and throws what it throws", async () => {
    expect(
      await inEvaluation(async () => {
        return 42;
      }),
    ).toBe(42);

    await expect(
      inEvaluation(async () => {
        throw new Error("evaluation failed");
      }),
    ).rejects.toThrow("evaluation failed");
  });
});

describe("MonitorStatusChangeFollowUp.queue", () => {
  it("puts a status change made in an evaluation in its monitor's line and queues the monitor's job", async () => {
    let lineWhenJobQueued: Array<string> = [];

    addJob.mockImplementation(async () => {
      lineWhenJobQueued = valkey.members(LINE_KEY);
      return {} as never;
    });

    const queued: boolean = await inEvaluation(() => {
      return MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
        projectId: PROJECT_ID,
        startsAt: EARLIER,
      });
    });

    expect(queued).toBe(true);

    // In the line, at the time the status change starts.
    expect(valkey.sortedSets.get(LINE_KEY)?.get(FIRST_ID.toString())).toBe(
      EARLIER.getTime(),
    );
    expect(valkey.expiries.get(LINE_KEY)).toBe(24 * 60 * 60);

    // In one transaction, and in the line before the job that reads it is queued.
    expect([...valkey.calls].sort()).toEqual(["exec", "expire", "zadd"]);
    expect(lineWhenJobQueued).toEqual([FIRST_ID.toString()]);

    expect(addJob).toHaveBeenCalledTimes(1);

    const [queueName, jobId, jobName, data, options]: Array<any> =
      addJob.mock.calls[0]!;

    expect(queueName).toBe(QueueName.Worker);
    expect(jobId).toMatch(
      new RegExp(`^monitor-status-follow-up-${MONITOR_ID.toString()}-`),
    );
    expect(jobName).toBe(MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB);
    expect(data).toEqual({
      monitorId: MONITOR_ID.toString(),
      projectId: PROJECT_ID.toString(),
    });
    expect(options).toEqual({
      skipExistenceCheck: true,
      attempts: 3,
      backoffDelayInMs: 5000,
      removeWhenDone: true,
      // One job at a time per monitor: one runs, one waits.
      deduplication: {
        id: `monitor-status-follow-up-${MONITOR_ID.toString()}`,
        keepLastIfActive: true,
      },
    });
  });

  it("gives every job its own id, so none is mistaken for one already done", async () => {
    await inEvaluation(async () => {
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
        startsAt: EARLIER,
      });
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: SECOND_ID,
        monitorId: MONITOR_ID,
        startsAt: LATER,
      });
    });

    expect(addJob).toHaveBeenCalledTimes(2);
    expect(addJob.mock.calls[0]![1]).not.toBe(addJob.mock.calls[1]![1]);
  });

  it("orders the line by when each status change starts, whatever order they were queued in", async () => {
    await inEvaluation(async () => {
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: SECOND_ID,
        monitorId: MONITOR_ID,
        startsAt: LATER,
      });
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
        startsAt: EARLIER,
      });
    });

    expect(
      (await MonitorStatusChangeFollowUp.getFirstInLine(MONITOR_ID, 10)).map(
        (id: ObjectID): string => {
          return id.toString();
        },
      ),
    ).toEqual([FIRST_ID.toString(), SECOND_ID.toString()]);
  });

  it("puts a status change without a start at the end of the line", async () => {
    const before: number = Date.now();

    await inEvaluation(() => {
      return MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
      });
    });

    const score: number | undefined = valkey.sortedSets
      .get(LINE_KEY)
      ?.get(FIRST_ID.toString());

    expect(score).toBeGreaterThanOrEqual(before);
    expect(score).toBeLessThanOrEqual(Date.now());
  });

  it("leaves a status change made elsewhere to be followed up where it was made, when its monitor has none waiting", async () => {
    const queued: boolean = await MonitorStatusChangeFollowUp.queue({
      statusChangeId: FIRST_ID,
      monitorId: MONITOR_ID,
      startsAt: EARLIER,
    });

    expect(queued).toBe(false);
    expect(valkey.calls).toEqual(["exists"]);
    expect(valkey.sortedSets.size).toBe(0);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("puts a status change made elsewhere behind the ones its monitor has waiting, to keep the monitor's messages in order", async () => {
    await inEvaluation(() => {
      return MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
        startsAt: EARLIER,
      });
    });

    // A person changes the monitor's status while the first still waits.
    const queued: boolean = await MonitorStatusChangeFollowUp.queue({
      statusChangeId: SECOND_ID,
      monitorId: MONITOR_ID,
      startsAt: LATER,
    });

    expect(queued).toBe(true);
    expect(valkey.members(LINE_KEY)).toEqual([
      FIRST_ID.toString(),
      SECOND_ID.toString(),
    ]);
    expect(addJob).toHaveBeenCalledTimes(2);
  });

  it("keeps each monitor's line to itself", async () => {
    const otherMonitorId: ObjectID = new ObjectID(
      "77777777-7777-4777-8777-777777777777",
    );

    await inEvaluation(() => {
      return MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
        startsAt: EARLIER,
      });
    });

    // The other monitor has nothing waiting: followed up where it is made.
    expect(
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: SECOND_ID,
        monitorId: otherMonitorId,
        startsAt: LATER,
      }),
    ).toBe(false);

    expect(await MonitorStatusChangeFollowUp.hasWaiting(otherMonitorId)).toBe(
      false,
    );
    expect(await MonitorStatusChangeFollowUp.hasWaiting(MONITOR_ID)).toBe(true);
  });

  it("is followed up where it was made when Valkey is not connected", async () => {
    isConnected = false;

    const queued: boolean = await inEvaluation(() => {
      return MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
        startsAt: EARLIER,
      });
    });

    expect(queued).toBe(false);
    expect(valkey.calls).toEqual([]);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("is followed up where it was made when there is no Valkey client at all", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue(null);

    expect(
      await inEvaluation(() => {
        return MonitorStatusChangeFollowUp.queue({
          statusChangeId: FIRST_ID,
          monitorId: MONITOR_ID,
          startsAt: EARLIER,
        });
      }),
    ).toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("is followed up where it was made when the line cannot take it, and no job is queued", async () => {
    valkey.failing.add("zadd");

    const queued: boolean = await inEvaluation(() => {
      return MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
        startsAt: EARLIER,
      });
    });

    expect(queued).toBe(false);
    expect(addJob).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        `Could not put status change ${FIRST_ID.toString()} of monitor ${MONITOR_ID.toString()} in its follow-up line`,
      ),
      expect.anything(),
    );
  });

  it("is followed up where it was made when Valkey cannot say whether the monitor has a line", async () => {
    valkey.failing.add("exists");

    expect(
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
        startsAt: EARLIER,
      }),
    ).toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("is followed up where it was made, and taken out of the line, when the job cannot be queued", async () => {
    addJob.mockRejectedValue(new Error("queue unavailable"));

    const queued: boolean = await inEvaluation(() => {
      return MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
        startsAt: EARLIER,
      });
    });

    expect(queued).toBe(false);
    // Not left for a later job to follow up a second time.
    expect(valkey.sortedSets.has(LINE_KEY)).toBe(false);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        `Could not queue the follow-up job of monitor ${MONITOR_ID.toString()}`,
      ),
      expect.anything(),
    );
  });

  it("never throws, even when neither the job nor the removal goes through", async () => {
    addJob.mockRejectedValue(new Error("queue unavailable"));
    valkey.failing.add("zrem");

    await expect(
      inEvaluation(() => {
        return MonitorStatusChangeFollowUp.queue({
          statusChangeId: FIRST_ID,
          monitorId: MONITOR_ID,
          startsAt: EARLIER,
        });
      }),
    ).resolves.toBe(false);
  });
});

describe("MonitorStatusChangeFollowUp - the job's side of the line", () => {
  beforeEach(async () => {
    await inEvaluation(async () => {
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: SECOND_ID,
        monitorId: MONITOR_ID,
        startsAt: LATER,
      });
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: FIRST_ID,
        monitorId: MONITOR_ID,
        startsAt: EARLIER,
      });
    });
    addJob.mockClear();
  });

  it("reads the first in line, earliest first", async () => {
    expect(
      (await MonitorStatusChangeFollowUp.getFirstInLine(MONITOR_ID)).map(
        (id: ObjectID): string => {
          return id.toString();
        },
      ),
    ).toEqual([FIRST_ID.toString()]);
  });

  it("takes a followed-up status change out, and the line is gone with the last", async () => {
    await MonitorStatusChangeFollowUp.remove(MONITOR_ID, FIRST_ID);

    expect(valkey.members(LINE_KEY)).toEqual([SECOND_ID.toString()]);
    expect(await MonitorStatusChangeFollowUp.hasWaiting(MONITOR_ID)).toBe(true);

    await MonitorStatusChangeFollowUp.remove(MONITOR_ID, SECOND_ID);

    expect(await MonitorStatusChangeFollowUp.hasWaiting(MONITOR_ID)).toBe(
      false,
    );
    expect(
      await MonitorStatusChangeFollowUp.getFirstInLine(MONITOR_ID),
    ).toEqual([]);
  });

  it("throws when Valkey is not connected, for the job to be tried again", async () => {
    isConnected = false;

    await expect(
      MonitorStatusChangeFollowUp.getFirstInLine(MONITOR_ID),
    ).rejects.toThrow("Valkey is not connected");
    await expect(
      MonitorStatusChangeFollowUp.remove(MONITOR_ID, FIRST_ID),
    ).rejects.toThrow("Valkey is not connected");
    await expect(
      MonitorStatusChangeFollowUp.hasWaiting(MONITOR_ID),
    ).rejects.toThrow("Valkey is not connected");
  });

  it("queues the monitor's next job later when asked", async () => {
    await MonitorStatusChangeFollowUp.queueJob({
      monitorId: MONITOR_ID,
      delayInMs: 60_000,
    });

    expect(addJob).toHaveBeenCalledTimes(1);
    expect(addJob.mock.calls[0]![3]).toEqual({
      monitorId: MONITOR_ID.toString(),
    });
    expect(addJob.mock.calls[0]![4]).toEqual(
      expect.objectContaining({
        delayInMs: 60_000,
        deduplication: {
          id: `monitor-status-follow-up-${MONITOR_ID.toString()}`,
          keepLastIfActive: true,
        },
      }),
    );
  });
});
