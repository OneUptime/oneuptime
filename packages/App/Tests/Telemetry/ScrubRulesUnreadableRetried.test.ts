import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * A QUEUED BATCH HELD BACK FOR ITS SCRUB RULES IS TRIED AGAIN, A BOUNDED
 * NUMBER OF TIMES, AND SAYS SO (#12550).
 *
 * A batch whose project has scrub rules this server never read and cannot
 * read now throws ScrubRulesUnreadableError (ScrubRulesNeverReadHeldBack
 * .test.ts drives each surface). Its job then, as settleFailedTelemetryJob
 * decides:
 *
 *   - an attempt that is not the last fails as it is: BullMQ tries it
 *     again, the body is kept for that try, and nothing is lost yet;
 *   - the attempt failed before it counted the batch against its
 *     resources' teams, labels and usage, so the next attempt counts it -
 *     once, when it stores the batch. Without that the batch was stored
 *     and never counted: a retry counts nothing;
 *   - the last attempt failing too, the batch is not stored: its body is
 *     deleted, the loss is recorded for the checks that rest on silence,
 *     counted (telemetry.ingest.rejected.count, scrub_rules_unreadable),
 *     and logged once a minute with how many since. The job leaves the
 *     queue, so an outage of any length holds at most three tries of each
 *     batch, over about 15 s.
 *
 * Only the queue worker, the body stores, the loss ledger and the ingest
 * services are replaced.
 * ---------------------------------------------------------------------------
 */

const handlers: Record<
  string,
  (job: unknown, token?: string) => Promise<void>
> = {};

jest.mock("Common/Server/Infrastructure/QueueWorker", () => {
  return {
    __esModule: true,
    default: {
      getWorker: (
        name: string,
        handler: (job: unknown, token?: string) => Promise<void>,
      ): void => {
        handlers[name] = handler;
      },
    },
  };
});

const processLogsFromQueue: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Services/OtelLogsIngestService", () => {
  return {
    __esModule: true,
    default: { processLogsFromQueue },
  };
});

const processFluentLogsFromQueue: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Services/FluentLogsIngestService", () => {
  return {
    __esModule: true,
    default: { processFluentLogsFromQueue },
  };
});

const deleteBody: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  return {
    __esModule: true,
    default: {
      deleteBody,
      refreshTtl: jest.fn(),
      readBody: jest.fn(),
      storeBody: jest.fn(),
    },
  };
});

const deleteReplayBody: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Utils/SessionReplayChunkStore", () => {
  return {
    __esModule: true,
    default: { deleteBody: deleteReplayBody },
  };
});

const recordLoss: jest.Mock = jest.fn();
jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestLoss", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryIngestLoss",
  );
  return {
    __esModule: true,
    ...actual,
    default: { record: recordLoss },
  };
});

jest.mock("../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder",
  );
  return {
    __esModule: true,
    ...actual,
    default: {
      ...(actual["default"] as Record<string, unknown>),
      decodeFromQueue: jest.fn().mockResolvedValue({ resourceLogs: [] }),
      decodeFromQueueMeasured: jest
        .fn()
        .mockResolvedValue({ body: { resourceLogs: [] }, decodedBytes: 2048 }),
    },
  };
});

jest.mock(
  "isolated-vm",
  () => {
    const ExternalCopy: jest.Mock = jest
      .fn()
      .mockImplementation((value: unknown) => {
        return {
          copyInto: jest.fn(() => {
            return value;
          }),
        };
      });
    const stub: Record<string, unknown> = {
      Isolate: jest.fn(),
      Reference: jest.fn(),
      Callback: jest.fn(),
      ExternalCopy,
    };
    return { __esModule: true, default: stub, ...stub };
  },
  { virtual: true },
);

import {
  SCRUB_RULES_LOSS_LOG_INTERVAL_MS,
  countsAttributionOn,
  forgetLoggedScrubRulesLosses,
  settleFailedTelemetryJob,
} from "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import {
  TelemetryIngestJobData,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { ScrubRulesUnreadableError } from "../../FeatureSet/Telemetry/Utils/ScrubRulesUnreadable";
import { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import logger from "Common/Server/Utils/Logger";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import TelemetryIngestAttribution from "Common/Server/Utils/Telemetry/TelemetryIngestAttribution";
import TelemetryIngestionBudget from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import { TelemetryIngestLossReason } from "Common/Server/Utils/Telemetry/TelemetryIngestLoss";

const PROJECT_ID: string = "11111111-1111-1111-1111-111111111111";
const BODY_KEY: string = "telemetry:body:k1";
const RECEIVED_AT: Date = new Date("2026-12-03T09:15:00.000Z");
const POSTGRES_DOWN: string = "Connection terminated due to connection timeout";

function heldBack(what: string = "log scrub rules"): ScrubRulesUnreadableError {
  return new ScrubRulesUnreadableError({
    what: what,
    projectId: PROJECT_ID,
    cause: new Error(POSTGRES_DOWN),
  });
}

function jobData(
  overrides?: Partial<TelemetryIngestJobData>,
): TelemetryIngestJobData {
  return {
    type: TelemetryType.Logs,
    projectId: PROJECT_ID,
    bodyKey: BODY_KEY,
    bodyFormat: "json",
    bodyEncoding: "none",
    productType: "Logs",
    requestHeaders: {},
    ingestionTimestamp: RECEIVED_AT,
    ...overrides,
  } as TelemetryIngestJobData;
}

interface FakeJob {
  id: string;
  name: string;
  timestamp: number;
  attemptsMade: number;
  opts: { attempts: number };
  data: TelemetryIngestJobData;
  updateData: jest.Mock<Promise<void>, [TelemetryIngestJobData]>;
  moveToDelayed: jest.Mock;
}

// As BullMQ keeps it: updateData writes the job's data for its next try.
function fakeJob(data: {
  attemptsMade?: number;
  attempts?: number;
  jobData?: TelemetryIngestJobData;
}): FakeJob {
  const job: FakeJob = {
    id: "logs-1",
    name: "ProcessTelemetry",
    timestamp: RECEIVED_AT.getTime(),
    attemptsMade: data.attemptsMade ?? 0,
    opts: { attempts: data.attempts ?? 3 },
    data: data.jobData ?? jobData(),
    updateData: jest.fn(
      async (updated: TelemetryIngestJobData): Promise<void> => {
        job.data = updated;
      },
    ),
    moveToDelayed: jest.fn().mockResolvedValue(undefined),
  };

  return job;
}

function settle(job: FakeJob, error: unknown): Promise<unknown> {
  return settleFailedTelemetryJob({
    job: job as unknown as QueueJob,
    token: "lock-token",
    queueName: QueueName.Telemetry,
    jobData: job.data,
    error: error,
  });
}

let rejectedCounterAdd: jest.Mock<void, [number, Record<string, string>]>;
let loggedErrors: Array<string>;
let loggedWarnings: Array<string>;

const realNow: () => number = Date.now.bind(Date);
let clockOffsetMs: number;

beforeEach(() => {
  jest.clearAllMocks();
  forgetLoggedScrubRulesLosses();
  clockOffsetMs = 0;
  loggedErrors = [];
  loggedWarnings = [];

  jest.spyOn(Date, "now").mockImplementation((): number => {
    return realNow() + clockOffsetMs;
  });

  rejectedCounterAdd = jest.fn();
  jest.spyOn(AppMetrics, "getIngestRejectedCounter").mockReturnValue({
    add: rejectedCounterAdd,
  } as never);

  jest.spyOn(logger, "error").mockImplementation(((message: unknown): void => {
    loggedErrors.push(
      message instanceof Error ? message.message : String(message),
    );
  }) as never);
  jest.spyOn(logger, "warn").mockImplementation(((message: unknown): void => {
    loggedWarnings.push(
      message instanceof Error ? message.message : String(message),
    );
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("an attempt that is not the last", () => {
  test("fails as it is, to be tried again: its body kept, nothing lost, and the next attempt marked to count the batch", async () => {
    const job: FakeJob = fakeJob({ attemptsMade: 0 });
    const error: ScrubRulesUnreadableError = heldBack();

    expect(await settle(job, error)).toBe(error);

    expect(deleteBody).not.toHaveBeenCalled();
    expect(recordLoss).not.toHaveBeenCalled();
    expect(rejectedCounterAdd).not.toHaveBeenCalled();
    expect(job.updateData).toHaveBeenCalledTimes(1);
    expect(job.data).toEqual({ ...jobData(), attributionCountsOnAttempt: 1 });
  });

  test("the second failing the same way leaves the counting to the third", async () => {
    const job: FakeJob = fakeJob({
      attemptsMade: 1,
      jobData: jobData({ attributionCountsOnAttempt: 1 }),
    });

    await settle(job, heldBack());

    expect(job.data.attributionCountsOnAttempt).toBe(2);
    expect(deleteBody).not.toHaveBeenCalled();
  });

  test("a run that was not the one to count the batch marks nothing: it was counted, or will be", async () => {
    // A run after a hand-back: the run handed back counted it.
    const handedBack: FakeJob = fakeJob({
      attemptsMade: 0,
      jobData: jobData({ wasHandedBack: true }),
    });

    await settle(handedBack, heldBack());
    expect(handedBack.updateData).not.toHaveBeenCalled();

    // The attempt after the counting one (which stored nothing, its insert refused).
    const afterCounting: FakeJob = fakeJob({
      attemptsMade: 2,
      attempts: 5,
      jobData: jobData({ attributionCountsOnAttempt: 1 }),
    });

    await settle(afterCounting, heldBack());
    expect(afterCounting.updateData).not.toHaveBeenCalled();
  });

  test("a mark Valkey refuses is logged, and the attempt fails as it is", async () => {
    const job: FakeJob = fakeJob({ attemptsMade: 0 });
    const error: ScrubRulesUnreadableError = heldBack();
    job.updateData.mockRejectedValueOnce(new Error("Connection is closed"));

    expect(await settle(job, error)).toBe(error);
    expect(loggedWarnings).toContain(
      "ProcessTelemetry: could not mark job logs-1 to count its batch on its next attempt; that attempt counts nothing against the batch's teams, labels and usage.",
    );
    expect(deleteBody).not.toHaveBeenCalled();
  });

  test("any other failure marks nothing, as before", async () => {
    const job: FakeJob = fakeJob({ attemptsMade: 0 });

    await settle(job, new Error("Too many parts"));

    expect(job.updateData).not.toHaveBeenCalled();
  });
});

describe("the last attempt", () => {
  test("the batch is not stored: its body is deleted, and the loss recorded, counted and logged", async () => {
    const job: FakeJob = fakeJob({ attemptsMade: 2 });
    const error: ScrubRulesUnreadableError = heldBack();

    expect(await settle(job, error)).toBe(error);

    expect(deleteBody).toHaveBeenCalledWith(BODY_KEY);
    expect(recordLoss).toHaveBeenCalledWith({
      receivedAt: RECEIVED_AT,
      reason: TelemetryIngestLossReason.ScrubRulesUnreadable,
    });
    expect(rejectedCounterAdd).toHaveBeenCalledWith(1, {
      "telemetry.signal": "logs",
      "telemetry.surface": "queue",
      reason: "scrub_rules_unreadable",
    });
    expect(loggedErrors).toEqual([
      `ProcessTelemetry: a batch of project ${PROJECT_ID} was not stored: its log scrub rules could not be read on any of its 3 tries, and it is never stored without them. Its body is deleted, and the loss recorded.`,
    ]);

    // No try comes after it: nothing to mark.
    expect(job.updateData).not.toHaveBeenCalled();
  });

  test("in an outage: each loss counted, and logged once a minute with how many since", async () => {
    for (let batch: number = 0; batch < 3; batch++) {
      await settle(fakeJob({ attemptsMade: 2 }), heldBack());
      clockOffsetMs += 10_000;
    }

    expect(rejectedCounterAdd).toHaveBeenCalledTimes(3);
    expect(recordLoss).toHaveBeenCalledTimes(3);
    expect(loggedErrors).toHaveLength(1);

    clockOffsetMs += SCRUB_RULES_LOSS_LOG_INTERVAL_MS;
    await settle(fakeJob({ attemptsMade: 2 }), heldBack());

    expect(loggedErrors).toHaveLength(2);
    expect(loggedErrors[1]).toContain(
      "(2 more batches were not stored for their scrub rules since the last report)",
    );
  });

  test("a trace batch's loss is counted as traces, and a session replay chunk's as session replay", async () => {
    await settle(
      fakeJob({
        attemptsMade: 2,
        jobData: jobData({ type: TelemetryType.Traces }),
      }),
      heldBack("trace scrub rules"),
    );
    await settle(
      fakeJob({
        attemptsMade: 2,
        jobData: jobData({
          type: TelemetryType.SessionReplay,
          bodyKey: "replay:chunk:k1",
        }),
      }),
      heldBack(),
    );

    expect(
      rejectedCounterAdd.mock.calls.map(
        (call: [number, Record<string, string>]): string => {
          return call[1]["telemetry.signal"]!;
        },
      ),
    ).toEqual(["traces", "session-replay"]);
    expect(deleteReplayBody).toHaveBeenCalledWith("replay:chunk:k1");
  });

  test("an unrecoverable failure is no loss of scrub rules: recorded as before", async () => {
    await settle(fakeJob({ attemptsMade: 2 }), new Error("Invalid body"));

    expect(recordLoss).not.toHaveBeenCalled();
    expect(rejectedCounterAdd).not.toHaveBeenCalled();
    expect(deleteBody).toHaveBeenCalledWith(BODY_KEY);
  });
});

describe("which run counts the batch against its resources", () => {
  test.each([
    // [attemptsMade, attributionCountsOnAttempt, wasHandedBack, counts]
    [0, undefined, undefined, true],
    [1, undefined, undefined, false],
    [2, undefined, undefined, false],
    [1, 1, undefined, true],
    [2, 1, undefined, false],
    [2, 2, undefined, true],
    [0, undefined, true, false],
    [1, 1, true, false],
  ] as Array<[number, number | undefined, boolean | undefined, boolean]>)(
    "attempts made %p, counts on attempt %p, handed back %p: %p",
    (
      attemptsMade: number,
      countsOn: number | undefined,
      wasHandedBack: boolean | undefined,
      counts: boolean,
    ) => {
      const data: TelemetryIngestJobData = jobData({
        ...(countsOn !== undefined
          ? { attributionCountsOnAttempt: countsOn }
          : {}),
        ...(wasHandedBack !== undefined
          ? { wasHandedBack: wasHandedBack }
          : {}),
      });

      expect(
        countsAttributionOn(
          fakeJob({ attemptsMade, jobData: data }) as unknown as QueueJob,
          data,
        ),
      ).toBe(counts);
    },
  );
});

describe("through the worker: held back, tried again, stored and counted once", () => {
  // What each attempt's attribution was told: whether it is a retry, which counts nothing.
  let isRetryOfAttempts: Array<boolean>;
  let reconcile: jest.Mock;

  beforeEach(() => {
    isRetryOfAttempts = [];
    processLogsFromQueue.mockReset();
    processFluentLogsFromQueue.mockReset();

    jest
      .spyOn(TelemetryIngestAttribution, "isNeededFor")
      .mockResolvedValue(true as never);
    jest
      .spyOn(TelemetryIngestAttribution, "forBatch")
      .mockImplementation((async (data: {
        isRetry?: boolean;
      }): Promise<unknown> => {
        isRetryOfAttempts.push(data.isRetry === true);
        return { settle: jest.fn(), admitResource: jest.fn() };
      }) as never);

    reconcile = jest.fn();
    jest
      .spyOn(TelemetryIngestionBudget, "reconcile")
      .mockImplementation(reconcile as never);
  });

  // One run of the job, as BullMQ makes it: what the worker threw, or null.
  async function run(job: FakeJob): Promise<unknown> {
    try {
      await handlers[QueueName.Telemetry]!(job, "lock-token");
      return null;
    } catch (err) {
      return err;
    } finally {
      // BullMQ counts a failed attempt once the worker has thrown.
      job.attemptsMade++;
    }
  }

  test("an OTLP logs batch: the first try held back, the second stores it - counted on the second, its budget charge settled once", async () => {
    const job: FakeJob = fakeJob({
      jobData: jobData({
        ingestionBudgetCharge: {
          projectId: PROJECT_ID,
          countedBytes: 1024,
          isExact: false,
        } as never,
      }),
    });
    const error: ScrubRulesUnreadableError = heldBack();

    processLogsFromQueue.mockRejectedValueOnce(error as never);
    expect(await run(job)).toBe(error);
    expect(deleteBody).not.toHaveBeenCalled();

    processLogsFromQueue.mockResolvedValueOnce(undefined as never);
    expect(await run(job)).toBeNull();

    // Counted by the try that stored it; the first counted nothing, failing first.
    expect(isRetryOfAttempts).toEqual([false, false]);
    expect(reconcile).toHaveBeenCalledTimes(1);
    expect(deleteBody).toHaveBeenCalledTimes(1);
    expect(recordLoss).not.toHaveBeenCalled();

    // Said once a minute where the rules failed to load, not as a job error.
    expect(loggedErrors).toEqual([]);
  });

  test("a Fluentd batch: the first try held back, the second stores it, counted on the second", async () => {
    const job: FakeJob = fakeJob({
      jobData: jobData({
        type: TelemetryType.FluentLogs,
        bodyKey: undefined,
        bodyFormat: undefined,
        productType: undefined,
        requestBody: { entries: [{ message: "login requested" }] },
      } as unknown as Partial<TelemetryIngestJobData>),
    });

    processFluentLogsFromQueue.mockRejectedValueOnce(heldBack() as never);
    expect(await run(job)).toBeInstanceOf(ScrubRulesUnreadableError);

    processFluentLogsFromQueue.mockResolvedValueOnce(undefined as never);
    expect(await run(job)).toBeNull();

    expect(isRetryOfAttempts).toEqual([false, false]);
  });

  test("held back on every try: three in all, then the body is deleted and the loss recorded once", async () => {
    const job: FakeJob = fakeJob({});

    processLogsFromQueue.mockRejectedValue(heldBack() as never);

    for (let attempt: number = 0; attempt < 3; attempt++) {
      expect(await run(job)).toBeInstanceOf(ScrubRulesUnreadableError);
      expect(deleteBody).toHaveBeenCalledTimes(attempt === 2 ? 1 : 0);
    }

    expect(job.attemptsMade).toBe(job.opts.attempts);
    expect(recordLoss).toHaveBeenCalledTimes(1);
    expect(rejectedCounterAdd).toHaveBeenCalledTimes(1);
    // None of the three stored it, so none counted it more than once.
    expect(isRetryOfAttempts).toEqual([false, false, false]);
  });

  test("a first try that failed for any other reason - its insert refused, once it had counted the batch - leaves the second counting nothing, as before", async () => {
    const job: FakeJob = fakeJob({});

    processLogsFromQueue.mockRejectedValueOnce(
      new Error("Failed to flush logs to ClickHouse") as never,
    );
    await run(job);

    processLogsFromQueue.mockResolvedValueOnce(undefined as never);
    await run(job);

    expect(isRetryOfAttempts).toEqual([false, true]);
    expect(job.updateData).not.toHaveBeenCalled();
  });
});
