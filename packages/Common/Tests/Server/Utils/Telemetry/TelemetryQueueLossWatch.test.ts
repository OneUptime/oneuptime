import TelemetryQueueLossWatch, {
  QUEUE_EPOCH_KEY,
  QUEUE_LOOK_TIMEOUT_MS,
  QUEUE_LOSS_ALLOWANCE_MS,
  QueueEpochInValkey,
  QueueEpochStore,
  QueueLook,
  QueuedJobsClient,
  QueuedJobsPipeline,
  TelemetryQueueLossWatch as Watch,
  readJobsWaitingByQueue,
} from "../../../../Server/Utils/Telemetry/TelemetryQueueLossWatch";
import { QueueName } from "../../../../Server/Infrastructure/Queue";
import { LostQueueJobs } from "../../../../Types/Telemetry/TelemetryIngestLossReason";
import TelemetryIngestLoss, {
  TelemetryIngestLossReason,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestLoss";
import ReceivingCoverage, {
  TelemetryEvaluationPlan,
} from "../../../../Server/Utils/Telemetry/ReceivingCoverage";
import TelemetryIngestBacklog from "../../../../Server/Utils/Telemetry/TelemetryIngestBacklog";
import AppMetrics from "../../../../Server/Utils/Telemetry/AppMetrics";
import InstanceIngestLossPeriodService from "../../../../Server/Services/InstanceIngestLossPeriodService";
import InstanceReceivingPeriodService, {
  ReceivingLedgerRead,
} from "../../../../Server/Services/InstanceReceivingPeriodService";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Redis from "../../../../Server/Infrastructure/Redis";
import {
  INGEST_BACKLOG_ALLOWANCE_MS,
  ReceivingGapReason,
} from "../../../../Utils/Telemetry/ReceivingGaps";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import { Redis as RedisClient } from "ioredis";

/*
 * #11820: the batches waiting in the ingest queue are lost with it when its
 * Valkey restarts without its data, is flushed, or fails over to an empty
 * replica - and no worker ever sees them fail, so nothing recorded the loss
 * and silence-based checks held the missing data against the resources it
 * came from (2026-11-27, when the queue was restarted with batches in it).
 *
 * The queue's Valkey now holds an epoch, set once and never removed. Every
 * process that takes ingress traffic looks at it each heartbeat, with how far
 * behind the queue is; an epoch gone or replaced since the last look is a
 * loss, recorded from the oldest batch the queue held then.
 */

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const SECOND: number = 1_000;
const MINUTE: number = 60 * SECOND;
const HEARTBEAT: number = 30 * SECOND;

// An hour before the real clock: a loss recorded is never "in the future".
const T0: Date = new Date(Date.now() - 60 * MINUTE);

function at(offsetMs: number): Date {
  return new Date(T0.getTime() + offsetMs);
}

/*
 * The queue's Valkey, as the epoch store sees it: SET NX semantics, and the
 * ways a Valkey goes wrong.
 */
class FakeQueueValkey {
  public epoch: string | null = null;
  public reads: number = 0;
  public arms: number = 0;
  public readFailure: Error | null = null;
  public readsHang: boolean = false;
  public armFailure: Error | null = null;
  public armAnswersNothing: boolean = false;

  public store(): QueueEpochStore {
    return {
      read: async (): Promise<string | null> => {
        this.reads++;

        if (this.readsHang) {
          return await new Promise<string | null>(() => {});
        }

        if (this.readFailure) {
          throw this.readFailure;
        }

        return this.epoch;
      },
      arm: async (epoch: string): Promise<string | null> => {
        this.arms++;

        if (this.armFailure) {
          throw this.armFailure;
        }

        if (this.epoch === null) {
          this.epoch = epoch;
        }

        return this.armAnswersNothing ? null : this.epoch;
      },
    };
  }

  // Restarted without its data, flushed, or failed over to an empty replica.
  public loseEverything(): void {
    this.epoch = null;
  }
}

// How far behind the queue is, as TelemetryIngestBacklog would say.
class FakeBacklog {
  public oldestUnstored: Date | null = null;
  public failure: Error | null = null;

  public read = async (): Promise<Date | null> => {
    if (this.failure) {
      throw this.failure;
    }

    return this.oldestUnstored;
  };
}

interface RecordedLoss {
  receivedAt: Date;
  reason: TelemetryIngestLossReason;
  lostQueues?: LostQueueJobs | undefined;
}

let epochsMade: number;

function newWatch(data: {
  valkey: FakeQueueValkey;
  backlog: FakeBacklog;
  recorded: Array<RecordedLoss>;
  lookTimeoutMs?: number;
}): Watch {
  return new Watch({
    store: data.valkey.store(),
    readOldestUnstored: data.backlog.read,
    recordLoss: (loss: RecordedLoss): void => {
      data.recorded.push(loss);
    },
    newEpoch: (): string => {
      epochsMade++;
      return `epoch-${epochsMade}`;
    },
    ...(data.lookTimeoutMs !== undefined
      ? { lookTimeoutMs: data.lookTimeoutMs }
      : {}),
  });
}

let valkey: FakeQueueValkey;
let backlog: FakeBacklog;
let recorded: Array<RecordedLoss>;
let watch: Watch;

beforeEach(() => {
  epochsMade = 0;
  valkey = new FakeQueueValkey();
  backlog = new FakeBacklog();
  recorded = [];
  watch = newWatch({ valkey, backlog, recorded });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("TelemetryQueueLossWatch: the first look", () => {
  test("a queue with no epoch gets one, and nothing is recorded: there is nothing to compare with", async () => {
    expect(await watch.check(at(0))).toBe(QueueLook.First);

    expect(valkey.epoch).toBe("epoch-1");
    expect(recorded).toEqual([]);
    expect(watch.getLastLook()).toEqual({
      epoch: "epoch-1",
      lookedAt: at(0),
      oldestUnstoredAt: null,
    });
  });

  test("a process joins the epoch already in place, and sets none of its own", async () => {
    valkey.epoch = "set-by-another-process";

    expect(await watch.check(at(0))).toBe(QueueLook.First);

    expect(valkey.arms).toBe(0);
    expect(valkey.epoch).toBe("set-by-another-process");
    expect(watch.getLastLook()?.epoch).toBe("set-by-another-process");
    expect(recorded).toEqual([]);
  });

  test("a process that starts after the queue was emptied records nothing: it never saw what was lost", async () => {
    // Nobody remembers an epoch: an upgrade that brings this in, or a queue emptied while every process was down.
    expect(valkey.epoch).toBeNull();

    expect(await watch.check(at(0))).toBe(QueueLook.First);
    expect(recorded).toEqual([]);
  });

  test("it remembers how far behind the queue was", async () => {
    backlog.oldestUnstored = at(-7 * MINUTE);

    await watch.check(at(0));

    expect(watch.getLastLook()?.oldestUnstoredAt).toEqual(at(-7 * MINUTE));
  });
});

describe("TelemetryQueueLossWatch: a queue that kept what it held", () => {
  test("the same epoch, look after look, is no loss", async () => {
    await watch.check(at(0));

    for (let beat: number = 1; beat <= 5; beat++) {
      backlog.oldestUnstored = at(beat * HEARTBEAT - 2 * MINUTE);
      expect(await watch.check(at(beat * HEARTBEAT))).toBe(QueueLook.Unchanged);
    }

    expect(recorded).toEqual([]);
    expect(valkey.arms).toBe(1);
    expect(watch.getLastLook()).toEqual({
      epoch: "epoch-1",
      lookedAt: at(5 * HEARTBEAT),
      oldestUnstoredAt: at(5 * HEARTBEAT - 2 * MINUTE),
    });
  });

  test("a queue that drained is remembered as holding nothing", async () => {
    backlog.oldestUnstored = at(-3 * MINUTE);
    await watch.check(at(0));

    backlog.oldestUnstored = null;
    await watch.check(at(HEARTBEAT));

    expect(watch.getLastLook()?.oldestUnstoredAt).toBeNull();
  });
});

describe("TelemetryQueueLossWatch: a queue that lost what it held", () => {
  test("an epoch that is gone is a loss, from the oldest batch the queue held at the last look", async () => {
    backlog.oldestUnstored = at(-11 * MINUTE);
    await watch.check(at(0));

    valkey.loseEverything();

    expect(await watch.check(at(HEARTBEAT))).toBe(QueueLook.Lost);
    expect(recorded).toEqual([
      {
        receivedAt: at(-11 * MINUTE),
        reason: TelemetryIngestLossReason.QueueLost,
      },
    ]);
  });

  test("the epoch is set again, so the next loss is seen too", async () => {
    await watch.check(at(0));
    valkey.loseEverything();

    await watch.check(at(HEARTBEAT));

    expect(valkey.epoch).toBe("epoch-2");
    expect(watch.getLastLook()?.epoch).toBe("epoch-2");
  });

  test("a queue that held nothing at the last look lost what reached it since: the loss starts at that look, less the allowance", async () => {
    backlog.oldestUnstored = null;
    await watch.check(at(0));

    valkey.loseEverything();
    await watch.check(at(HEARTBEAT));

    expect(recorded).toEqual([
      {
        receivedAt: at(-QUEUE_LOSS_ALLOWANCE_MS),
        reason: TelemetryIngestLossReason.QueueLost,
      },
    ]);
  });

  test("the allowance is the pipeline's normal lag", () => {
    expect(QUEUE_LOSS_ALLOWANCE_MS).toBe(INGEST_BACKLOG_ALLOWANCE_MS);
    expect(QUEUE_LOSS_ALLOWANCE_MS).toBeGreaterThanOrEqual(HEARTBEAT);
  });

  test("an oldest batch younger than the allowance still counts from the allowance: whichever is earlier", async () => {
    backlog.oldestUnstored = at(-10 * SECOND);
    await watch.check(at(0));

    valkey.loseEverything();
    await watch.check(at(HEARTBEAT));

    expect(recorded[0]?.receivedAt).toEqual(at(-QUEUE_LOSS_ALLOWANCE_MS));
  });

  test("an epoch another process already set again is a loss too", async () => {
    await watch.check(at(0));

    // Another process saw the loss first and set a new epoch.
    valkey.loseEverything();
    valkey.epoch = "set-again-by-another-process";

    expect(await watch.check(at(HEARTBEAT))).toBe(QueueLook.Lost);
    expect(recorded).toHaveLength(1);
    // This process set none: it took the one in place.
    expect(valkey.arms).toBe(1);
    expect(watch.getLastLook()?.epoch).toBe("set-again-by-another-process");
  });

  test("losses in a row are each recorded, each from the look before it", async () => {
    backlog.oldestUnstored = at(-11 * MINUTE);
    await watch.check(at(0));

    valkey.loseEverything();
    // The backlog this look reads may be of what was just lost.
    backlog.oldestUnstored = at(-11 * MINUTE);
    expect(await watch.check(at(HEARTBEAT))).toBe(QueueLook.Lost);

    valkey.loseEverything();
    expect(await watch.check(at(2 * HEARTBEAT))).toBe(QueueLook.Lost);

    expect(
      recorded.map((loss: RecordedLoss): Date => {
        return loss.receivedAt;
      }),
    ).toEqual([
      at(-11 * MINUTE),
      // From the look that found the first loss, not from what that loss took.
      at(HEARTBEAT - QUEUE_LOSS_ALLOWANCE_MS),
    ]);
  });

  test("the look that finds a loss does not carry the lost backlog forward", async () => {
    await watch.check(at(0));

    valkey.loseEverything();
    backlog.oldestUnstored = at(-30 * MINUTE);
    await watch.check(at(HEARTBEAT));

    expect(watch.getLastLook()).toEqual({
      epoch: "epoch-2",
      lookedAt: at(HEARTBEAT),
      oldestUnstoredAt: null,
    });
  });

  test("after a loss, a queue that keeps its new epoch loses nothing more", async () => {
    await watch.check(at(0));
    valkey.loseEverything();
    await watch.check(at(HEARTBEAT));

    expect(await watch.check(at(2 * HEARTBEAT))).toBe(QueueLook.Unchanged);
    expect(await watch.check(at(3 * HEARTBEAT))).toBe(QueueLook.Unchanged);
    expect(recorded).toHaveLength(1);
  });

  test("a loss long after the last look - Valkey away for hours - still counts from that look", async () => {
    backlog.oldestUnstored = at(-4 * MINUTE);
    await watch.check(at(0));

    // Every look failed while Valkey was away (see below), and it came back empty.
    valkey.loseEverything();
    expect(await watch.check(at(3 * 60 * MINUTE))).toBe(QueueLook.Lost);

    expect(recorded[0]?.receivedAt).toEqual(at(-4 * MINUTE));
  });
});

describe("TelemetryQueueLossWatch: a queue that cannot be read is no look", () => {
  test("a Valkey error is not a missing epoch: nothing is recorded and the last look stands", async () => {
    backlog.oldestUnstored = at(-6 * MINUTE);
    await watch.check(at(0));
    const before: ReturnType<Watch["getLastLook"]> = watch.getLastLook();

    valkey.readFailure = new Error(
      "READONLY You can't write against a read only replica.",
    );

    expect(await watch.check(at(HEARTBEAT))).toBe(QueueLook.Unreadable);
    expect(recorded).toEqual([]);
    expect(valkey.arms).toBe(1);
    expect(watch.getLastLook()).toBe(before);
  });

  test("a loss behind an unreadable stretch is still recorded from the last look that read the queue", async () => {
    backlog.oldestUnstored = at(-6 * MINUTE);
    await watch.check(at(0));

    valkey.readFailure = new Error("Connection is closed.");
    await watch.check(at(HEARTBEAT));
    await watch.check(at(2 * HEARTBEAT));

    valkey.readFailure = null;
    valkey.loseEverything();
    backlog.oldestUnstored = null;

    expect(await watch.check(at(3 * HEARTBEAT))).toBe(QueueLook.Lost);
    expect(recorded).toEqual([
      {
        receivedAt: at(-6 * MINUTE),
        reason: TelemetryIngestLossReason.QueueLost,
      },
    ]);
  });

  test("a backlog that cannot be read is no look either, and the epoch is not read", async () => {
    await watch.check(at(0));
    const readsBefore: number = valkey.reads;

    backlog.failure = new Error("Connection is closed.");

    expect(await watch.check(at(HEARTBEAT))).toBe(QueueLook.Unreadable);
    expect(valkey.reads).toBe(readsBefore);
    expect(watch.getLastLook()?.lookedAt).toEqual(at(0));
  });

  test("a Valkey that does not answer in time is cut off: no look, never a loss", async () => {
    const slow: Watch = newWatch({
      valkey,
      backlog,
      recorded,
      lookTimeoutMs: 20,
    });
    await slow.check(at(0));

    valkey.readsHang = true;
    valkey.loseEverything();

    expect(await slow.check(at(HEARTBEAT))).toBe(QueueLook.Unreadable);
    expect(recorded).toEqual([]);
    expect(slow.getLastLook()?.lookedAt).toEqual(at(0));
  });

  test("a look is cut off well before the next heartbeat", () => {
    expect(QUEUE_LOOK_TIMEOUT_MS).toBeLessThan(HEARTBEAT);
  });

  test("an epoch that cannot be set again leaves the loss to the next look, which records it once", async () => {
    backlog.oldestUnstored = at(-9 * MINUTE);
    await watch.check(at(0));

    valkey.loseEverything();
    valkey.armFailure = new Error(
      "OOM command not allowed when used memory > 'maxmemory'.",
    );

    expect(await watch.check(at(HEARTBEAT))).toBe(QueueLook.Unreadable);
    expect(recorded).toEqual([]);

    valkey.armFailure = null;

    expect(await watch.check(at(2 * HEARTBEAT))).toBe(QueueLook.Lost);
    expect(await watch.check(at(3 * HEARTBEAT))).toBe(QueueLook.Unchanged);
    expect(recorded).toEqual([
      {
        receivedAt: at(-9 * MINUTE),
        reason: TelemetryIngestLossReason.QueueLost,
      },
    ]);
  });

  test("an epoch that is set but answers nothing is no look", async () => {
    valkey.armAnswersNothing = true;

    expect(await watch.check(at(0))).toBe(QueueLook.Unreadable);
    expect(watch.getLastLook()).toBeNull();
  });
});

describe("TelemetryQueueLossWatch: several processes at once", () => {
  test("each that saw the old epoch records the loss from its own last look, one sets the epoch again, and all agree on it", async () => {
    const recordedBy: Record<string, Array<RecordedLoss>> = {
      a: [],
      b: [],
      c: [],
    };
    const watches: Record<string, Watch> = {
      a: newWatch({ valkey, backlog, recorded: recordedBy["a"]! }),
      b: newWatch({ valkey, backlog, recorded: recordedBy["b"]! }),
      c: newWatch({ valkey, backlog, recorded: recordedBy["c"]! }),
    };

    // Each looks a few seconds apart, the queue behind by a different amount.
    backlog.oldestUnstored = at(-8 * MINUTE);
    await watches["a"]!.check(at(0));
    backlog.oldestUnstored = at(-7 * MINUTE);
    await watches["b"]!.check(at(5 * SECOND));
    backlog.oldestUnstored = null;
    await watches["c"]!.check(at(10 * SECOND));

    expect(valkey.arms).toBe(1);

    valkey.loseEverything();

    expect(await watches["b"]!.check(at(HEARTBEAT))).toBe(QueueLook.Lost);
    expect(await watches["a"]!.check(at(HEARTBEAT + 2 * SECOND))).toBe(
      QueueLook.Lost,
    );
    expect(await watches["c"]!.check(at(HEARTBEAT + 4 * SECOND))).toBe(
      QueueLook.Lost,
    );

    // b saw it first and set the new epoch; a and c took b's.
    expect(valkey.epoch).toBe("epoch-2");
    for (const name of ["a", "b", "c"]) {
      expect(watches[name]!.getLastLook()?.epoch).toBe("epoch-2");
    }

    /*
     * Each records from its own last look. The ledger merges them into one
     * stretch from the earliest (InstanceIngestLossPeriodPostgres: "many
     * workers recording losses at once converge on one stretch").
     */
    expect(
      recordedBy["a"]!.map((l: RecordedLoss) => {
        return l.receivedAt;
      }),
    ).toEqual([at(-8 * MINUTE)]);
    expect(
      recordedBy["b"]!.map((l: RecordedLoss) => {
        return l.receivedAt;
      }),
    ).toEqual([at(-7 * MINUTE)]);
    expect(
      recordedBy["c"]!.map((l: RecordedLoss) => {
        return l.receivedAt;
      }),
    ).toEqual([at(10 * SECOND - QUEUE_LOSS_ALLOWANCE_MS)]);
  });

  test("a process that starts after the loss records nothing, while those that saw it do", async () => {
    const early: Watch = watch;
    await early.check(at(0));

    valkey.loseEverything();

    const late: Watch = newWatch({ valkey, backlog, recorded });
    expect(await late.check(at(HEARTBEAT))).toBe(QueueLook.First);
    expect(recorded).toEqual([]);

    expect(await early.check(at(HEARTBEAT + SECOND))).toBe(QueueLook.Lost);
    expect(recorded).toHaveLength(1);
  });
});

describe("QueueEpochInValkey: the epoch on the queue's own connection", () => {
  let client: RedisClient;
  let get: Mock<(key: string) => Promise<string | null>>;
  let set: Mock<(...args: Array<unknown>) => Promise<string | null>>;
  let stored: string | null;

  beforeEach(() => {
    stored = null;
    client = new RedisClient({ lazyConnect: true, enableOfflineQueue: false });
    Object.defineProperty(client, "status", {
      configurable: true,
      value: "ready",
    });

    get = jest.fn(async (): Promise<string | null> => {
      return stored;
    });
    set = jest.fn(async (...args: Array<unknown>): Promise<string | null> => {
      // SET key value NX: only when there is none.
      if (stored !== null) {
        return null;
      }

      stored = args[1] as string;
      return "OK";
    });
    (client as unknown as { get: unknown }).get = get;
    (client as unknown as { set: unknown }).set = set;

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "getBullMQConnection").mockReturnValue(client);
  });

  afterEach(() => {
    client.disconnect();
  });

  test("reads the epoch under its own key, from the connection the ingest queues use", async () => {
    stored = "epoch-in-place";

    expect(await QueueEpochInValkey.read()).toBe("epoch-in-place");
    expect(get).toHaveBeenCalledWith(QUEUE_EPOCH_KEY);
  });

  test("a queue with no epoch reads as none", async () => {
    expect(await QueueEpochInValkey.read()).toBeNull();
  });

  test("sets the epoch only if none is in place (SET NX), and answers with the one in place", async () => {
    expect(await QueueEpochInValkey.arm("mine")).toBe("mine");
    expect(set).toHaveBeenCalledWith(QUEUE_EPOCH_KEY, "mine", "NX");

    // A second process arming at the same time gets the first one's.
    expect(await QueueEpochInValkey.arm("theirs")).toBe("mine");
  });

  test("a Valkey that is not connected cannot be read: an error, never a missing epoch", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await expect(QueueEpochInValkey.read()).rejects.toThrow();
    await expect(QueueEpochInValkey.arm("mine")).rejects.toThrow();
    expect(get).not.toHaveBeenCalled();
  });

  test("a queue connection that is not ready cannot be read", async () => {
    Object.defineProperty(client, "status", {
      configurable: true,
      value: "reconnecting",
    });

    await expect(QueueEpochInValkey.read()).rejects.toThrow();
    expect(get).not.toHaveBeenCalled();
  });

  test("without a shared queue connection there is nothing to read", async () => {
    jest
      .spyOn(Redis, "getBullMQConnection")
      .mockReturnValue({ host: "localhost", port: 6379 });

    await expect(QueueEpochInValkey.read()).rejects.toThrow();
  });

  test("the key is the watch's own, apart from the queues' and the bodies' keys", () => {
    expect(QUEUE_EPOCH_KEY).toBe("telemetry:ingest-queue-epoch");
    expect(QUEUE_EPOCH_KEY.startsWith("bull:")).toBe(false);
    expect(QUEUE_EPOCH_KEY.startsWith("telemetry:body:")).toBe(false);
  });
});

describe("a queue that came back empty, from the watch to the verdicts", () => {
  const originalWriteLoss: typeof TelemetryIngestLoss.writeLoss =
    TelemetryIngestLoss.writeLoss;
  let written: Array<Date>;
  let rejected: { add: Mock<(value: number, attributes: unknown) => void> };

  beforeEach(() => {
    TelemetryIngestLoss.reset();
    ReceivingCoverage.clearCache();
    written = [];
    TelemetryIngestLoss.writeLoss = async (
      earliestReceivedAt: Date,
    ): Promise<unknown> => {
      written.push(earliestReceivedAt);
      return true;
    };
    rejected = { add: jest.fn() };
    jest
      .spyOn(AppMetrics, "getIngestRejectedCounter")
      .mockReturnValue(
        rejected as unknown as ReturnType<
          typeof AppMetrics.getIngestRejectedCounter
        >,
      );
  });

  afterEach(() => {
    TelemetryIngestLoss.reset();
    TelemetryIngestLoss.writeLoss = originalWriteLoss;
    ReceivingCoverage.clearCache();
  });

  test("the loss reaches the ledger as one stretch, is counted, and a telemetry check over it waits", async () => {
    const live: Watch = new Watch({
      store: valkey.store(),
      readOldestUnstored: backlog.read,
      recordLoss: (loss: RecordedLoss): void => {
        TelemetryIngestLoss.record(loss);
      },
    });

    // The queue was twelve minutes behind; then its Valkey came back empty.
    backlog.oldestUnstored = at(-12 * MINUTE);
    await live.check(at(0));
    valkey.loseEverything();
    expect(await live.check(at(HEARTBEAT))).toBe(QueueLook.Lost);

    await TelemetryIngestLoss.flush();

    expect(written).toEqual([at(-12 * MINUTE)]);
    expect(rejected.add).toHaveBeenCalledWith(1, {
      "telemetry.signal": "unknown",
      "telemetry.surface": "queue",
      reason: "queue_lost",
    });

    // The ledger now holds that stretch: OneUptime up throughout otherwise.
    const now: Date = at(HEARTBEAT + 10 * SECOND);
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(InstanceReceivingPeriodService, "readLedger")
      .mockImplementation(async (): Promise<ReceivingLedgerRead> => {
        return {
          periods: [
            {
              startedAt: at(-10 * 24 * 60 * MINUTE),
              lastReceivingAt: at(HEARTBEAT),
            },
          ],
          latestReceivingAt: at(HEARTBEAT),
          now,
        };
      });
    jest
      .spyOn(TelemetryIngestBacklog, "getOldestWaitingSince")
      .mockResolvedValue(null);
    jest
      .spyOn(InstanceIngestLossPeriodService, "readLossPeriods")
      .mockResolvedValue([
        { startedAt: written[0]!, lastLostAt: at(HEARTBEAT + 5 * SECOND) },
      ]);

    // A heartbeat monitor over the past five minutes: no data opens an incident.
    const plan: TelemetryEvaluationPlan =
      await ReceivingCoverage.planTelemetryEvaluation({
        windowInMs: 5 * MINUTE,
        now,
      });

    expect(plan.evaluate).toBe(false);
    expect(plan.deferredBecause).toBe(ReceivingGapReason.NotReceiving);
  });
});

/*
 * #12773: every queue lives in the queue's Valkey, so a loss of it takes the
 * notifications not yet sent and the workflow runs too. Each look counts
 * the jobs waiting in each queue, and a loss names the queues that held any
 * at the last look.
 */
describe("TelemetryQueueLossWatch: the queues a loss took jobs from", () => {
  let queued: LostQueueJobs | null;
  let countFailure: Error | null;
  let counted: Watch;

  beforeEach(() => {
    queued = { WorkerNotifications: 42, Workflow: 3 };
    countFailure = null;
    counted = new Watch({
      store: valkey.store(),
      readOldestUnstored: backlog.read,
      readQueuedJobs: async (): Promise<LostQueueJobs | null> => {
        if (countFailure) {
          throw countFailure;
        }

        return queued;
      },
      recordLoss: (loss: RecordedLoss): void => {
        recorded.push(loss);
      },
      newEpoch: (): string => {
        epochsMade++;
        return `epoch-${epochsMade}`;
      },
    });
  });

  test("a loss names the queues that held jobs at the last look, with how many", async () => {
    await counted.check(at(0));

    expect(counted.getLastLook()?.queuedJobs).toEqual({
      WorkerNotifications: 42,
      Workflow: 3,
    });

    // What waits by the time Valkey is back is not what was lost.
    queued = { WorkerNotifications: 1 };
    valkey.loseEverything();

    expect(await counted.check(at(HEARTBEAT))).toBe(QueueLook.Lost);
    expect(recorded).toEqual([
      {
        receivedAt: at(-QUEUE_LOSS_ALLOWANCE_MS),
        reason: TelemetryIngestLossReason.QueueLost,
        lostQueues: { WorkerNotifications: 42, Workflow: 3 },
      },
    ]);
  });

  test("the look that finds a loss does not carry its count forward: it may be of the queues before it", async () => {
    await counted.check(at(0));
    valkey.loseEverything();
    await counted.check(at(HEARTBEAT));

    expect(counted.getLastLook()?.queuedJobs).toBeUndefined();

    valkey.loseEverything();
    await counted.check(at(2 * HEARTBEAT));

    expect(recorded[1]).not.toHaveProperty("lostQueues");
  });

  test("a look that found no job waiting names none", async () => {
    queued = null;
    await counted.check(at(0));
    valkey.loseEverything();
    await counted.check(at(HEARTBEAT));

    expect(recorded).toHaveLength(1);
    expect(recorded[0]).not.toHaveProperty("lostQueues");
  });

  test("a count that fails never fails the look: the loss is still seen, without names", async () => {
    countFailure = new Error(
      "READONLY You can't write against a read only replica.",
    );

    expect(await counted.check(at(0))).toBe(QueueLook.First);

    valkey.loseEverything();

    expect(await counted.check(at(HEARTBEAT))).toBe(QueueLook.Lost);
    expect(recorded).toEqual([
      {
        receivedAt: at(-QUEUE_LOSS_ALLOWANCE_MS),
        reason: TelemetryIngestLossReason.QueueLost,
      },
    ]);
  });
});

// A pipeline of the queue's connection: answers each key from `answers`.
class FakeQueuedJobsPipeline implements QueuedJobsPipeline {
  public commands: Array<[string, string]> = [];
  public execs: number = 0;
  public answers: Record<string, number | Error>;
  public answersNothing: boolean = false;

  public constructor(answers: Record<string, number | Error>) {
    this.answers = answers;
  }

  public llen(key: string): QueuedJobsPipeline {
    this.commands.push(["llen", key]);
    return this;
  }

  public zcard(key: string): QueuedJobsPipeline {
    this.commands.push(["zcard", key]);
    return this;
  }

  public async exec(): Promise<Array<[Error | null, unknown]> | null> {
    this.execs++;

    if (this.answersNothing) {
      return null;
    }

    return this.commands.map(
      ([, key]: [string, string]): [Error | null, unknown] => {
        const answer: number | Error | undefined = this.answers[key];

        return answer instanceof Error ? [answer, null] : [null, answer ?? 0];
      },
    );
  }
}

describe("readJobsWaitingByQueue: the jobs waiting in each queue, in one round trip", () => {
  test("counts the wait and paused lists, the jobs with a priority, and the delayed set less each schedule's next run", async () => {
    const pipeline: FakeQueuedJobsPipeline = new FakeQueuedJobsPipeline({
      "bull:WorkerNotifications:wait": 30,
      "bull:WorkerNotifications:paused": 0,
      "bull:WorkerNotifications:prioritized": 2,
      "bull:WorkerNotifications:delayed": 15,
      "bull:WorkerNotifications:repeat": 5,
      "bull:Workflow:paused": 3,
      // Nothing but each schedule's next run, which comes back by itself.
      "bull:Worker:delayed": 127,
      "bull:Worker:repeat": 127,
      // Read mid-promotion: never below none.
      "bull:WorkerCritical:delayed": 10,
      "bull:WorkerCritical:repeat": 12,
    });

    expect(
      await readJobsWaitingByQueue({
        pipeline: (): QueuedJobsPipeline => {
          return pipeline;
        },
      }),
    ).toEqual({ WorkerNotifications: 42, Workflow: 3 });

    // Every queue, five reads each, sent at once.
    expect(pipeline.execs).toBe(1);
    expect(pipeline.commands).toHaveLength(Object.values(QueueName).length * 5);
    expect(pipeline.commands.slice(0, 5)).toEqual([
      ["llen", `bull:${Object.values(QueueName)[0]}:wait`],
      ["llen", `bull:${Object.values(QueueName)[0]}:paused`],
      ["zcard", `bull:${Object.values(QueueName)[0]}:prioritized`],
      ["zcard", `bull:${Object.values(QueueName)[0]}:delayed`],
      ["zcard", `bull:${Object.values(QueueName)[0]}:repeat`],
    ]);
  });

  test("a queue whose counts could not be read is left out, and none waiting is null", async () => {
    const pipeline: FakeQueuedJobsPipeline = new FakeQueuedJobsPipeline({
      "bull:Telemetry:wait": new Error("WRONGTYPE"),
      "bull:Telemetry:delayed": 9,
      "bull:Runbook:wait": 2,
    });
    const client: QueuedJobsClient = {
      pipeline: (): QueuedJobsPipeline => {
        return pipeline;
      },
    };

    expect(await readJobsWaitingByQueue(client)).toEqual({ Runbook: 2 });

    pipeline.answers = {};
    pipeline.commands = [];
    expect(await readJobsWaitingByQueue(client)).toBeNull();

    pipeline.answersNothing = true;
    expect(await readJobsWaitingByQueue(client)).toBeNull();
  });
});

describe("the watch every heartbeat uses", () => {
  test("is a watch of the real queue: it looks at the backlog and the epoch in Valkey", () => {
    expect(TelemetryQueueLossWatch).toBeInstanceOf(Watch);
  });

  test("never throws, even with no Valkey at all: no look", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest
      .spyOn(TelemetryIngestBacklog, "getOldestWaitingSince")
      .mockResolvedValue(null);

    TelemetryQueueLossWatch.reset();

    expect(await TelemetryQueueLossWatch.check(at(0))).toBe(
      QueueLook.Unreadable,
    );
    expect(TelemetryQueueLossWatch.getLastLook()).toBeNull();
  });
});
