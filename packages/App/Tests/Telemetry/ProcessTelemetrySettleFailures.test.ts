import { describe, expect, test, beforeEach } from "@jest/globals";

/*
 * What a telemetry job's failure means (2026-11-27), as settleFailedTelemetryJob
 * decides it:
 *   - rows held while ClickHouse refused them, the worker shutting down: the
 *     job goes back to its queue without using an attempt, and its next run
 *     counts nothing a second time;
 *   - a body that ran out before the job ran: the batch is lost - recorded
 *     for the monitors, and the job failed for good;
 *   - its last attempt: the body is deleted, and a loss to a ClickHouse that
 *     kept refusing is recorded;
 *   - anything else: the attempt fails, the body stays for the retry.
 * And which jobs' rows the fan-in writer may hold: bulk telemetry and session
 * replay, not monitoring work.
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

let rowsMayBeHeldWhenProcessed: boolean | null = null;
const processTracesFromQueue: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Services/OtelTracesIngestService", () => {
  return {
    __esModule: true,
    default: { processTracesFromQueue },
  };
});

const deleteBody: jest.Mock = jest.fn();
const refreshTtl: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  return {
    __esModule: true,
    default: {
      deleteBody,
      refreshTtl,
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
      decodeFromQueue: jest.fn().mockResolvedValue({ resourceSpans: [] }),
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
  HAND_BACK_DELAY_MS,
  getReceivedAt,
  mayHoldRowsOf,
  settleFailedTelemetryJob,
} from "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import {
  TelemetryIngestJobData,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { TelemetryBodyMissingError } from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import { mayRowsBeHeld } from "Common/Server/Utils/Telemetry/FanInHoldContext";
import {
  FanInHoldInterruptedError,
  FanInInsertError,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import { TelemetryIngestLossReason } from "Common/Server/Utils/Telemetry/TelemetryIngestLoss";

const BODY_KEY: string = "telemetry:body:k1";
const RECEIVED_AT: Date = new Date("2026-11-27T23:15:00.000Z");

function jobData(
  overrides?: Partial<TelemetryIngestJobData>,
): TelemetryIngestJobData {
  return {
    type: TelemetryType.Traces,
    projectId: "11111111-1111-1111-1111-111111111111",
    bodyKey: BODY_KEY,
    bodyFormat: "json",
    bodyEncoding: "none",
    productType: "Traces",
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
  updateData: jest.Mock;
  moveToDelayed: jest.Mock;
}

function fakeJob(data: {
  attemptsMade?: number;
  jobData?: TelemetryIngestJobData;
}): FakeJob {
  return {
    id: "traces-1",
    name: "ProcessTelemetry",
    timestamp: RECEIVED_AT.getTime(),
    attemptsMade: data.attemptsMade ?? 0,
    opts: { attempts: 3 },
    data: data.jobData ?? jobData(),
    updateData: jest.fn().mockResolvedValue(undefined),
    moveToDelayed: jest.fn().mockResolvedValue(undefined),
  };
}

// A ClickHouse refusal, as the writer reads one: a numeric code (252 TOO_MANY_PARTS).
function storageRefusal(): FanInInsertError {
  return new FanInInsertError({
    tableName: "SpanItemV3",
    attempts: 6,
    cause: Object.assign(new Error("Too many parts"), { code: "252" }),
  });
}

function settle(
  job: FakeJob,
  error: unknown,
  token?: string,
): Promise<unknown> {
  return settleFailedTelemetryJob({
    job: job as unknown as QueueJob,
    token: token,
    queueName: QueueName.Telemetry,
    jobData: job.data,
    error: error,
  });
}

beforeEach(() => {
  jest.clearAllMocks();
  rowsMayBeHeldWhenProcessed = null;
});

describe("a job whose rows were held when its worker began shutting down", () => {
  test("goes back to its queue without using an attempt, marked so its next run counts nothing again", async () => {
    const job: FakeJob = fakeJob({});
    const before: number = Date.now();

    // As an ingest service rethrows it: wrapped, the writer's error its cause.
    const thrown: unknown = await settle(
      job,
      Object.assign(new Error("Failed to flush spans to ClickHouse"), {
        cause: new FanInHoldInterruptedError({
          tableName: "SpanItemV3",
          attempts: 9,
          cause: new Error("Too many parts"),
        }),
      }),
      "lock-token",
    );

    expect((thrown as Error).name).toBe("DelayedError");
    expect(job.updateData).toHaveBeenCalledWith({
      ...job.data,
      wasHandedBack: true,
    });
    expect(job.moveToDelayed).toHaveBeenCalledTimes(1);
    const [dueAt, token] = job.moveToDelayed.mock.calls[0] as [number, string];
    expect(token).toBe("lock-token");
    expect(dueAt).toBeGreaterThanOrEqual(before + HAND_BACK_DELAY_MS);
    expect(dueAt).toBeLessThan(Date.now() + HAND_BACK_DELAY_MS + 1000);

    // Nothing was lost, and the body stays for the worker that runs it next.
    expect(recordLoss).not.toHaveBeenCalled();
    expect(deleteBody).not.toHaveBeenCalled();
  });

  test("without the worker's lock it cannot be handed back, and fails this attempt instead", async () => {
    const job: FakeJob = fakeJob({});
    const interrupted: FanInHoldInterruptedError =
      new FanInHoldInterruptedError({
        tableName: "SpanItemV3",
        attempts: 9,
        cause: null,
      });

    expect(await settle(job, interrupted)).toBe(interrupted);
    expect(job.moveToDelayed).not.toHaveBeenCalled();
  });

  test("a hand-back Valkey refuses fails this attempt instead", async () => {
    const job: FakeJob = fakeJob({});
    job.moveToDelayed.mockRejectedValueOnce(new Error("Connection is closed"));
    const interrupted: FanInHoldInterruptedError =
      new FanInHoldInterruptedError({
        tableName: "SpanItemV3",
        attempts: 9,
        cause: null,
      });

    expect(await settle(job, interrupted, "lock-token")).toBe(interrupted);
  });
});

describe("a job whose body ran out before it ran", () => {
  test("is a lost batch: recorded at its arrival, and failed for good", async () => {
    const job: FakeJob = fakeJob({});

    const thrown: unknown = await settle(
      job,
      new TelemetryBodyMissingError(BODY_KEY),
    );

    expect((thrown as Error).name).toBe("UnrecoverableError");
    expect((thrown as Error).message).toMatch(/was gone when its worker came/);
    expect(recordLoss).toHaveBeenCalledWith({
      receivedAt: RECEIVED_AT,
      reason: TelemetryIngestLossReason.BodyExpired,
    });
  });
});

describe("a job's last attempt", () => {
  test("lost to a ClickHouse that kept refusing it: recorded, and its body deleted", async () => {
    const job: FakeJob = fakeJob({ attemptsMade: 2 });
    const error: FanInInsertError = storageRefusal();

    expect(await settle(job, error)).toBe(error);
    expect(recordLoss).toHaveBeenCalledWith({
      receivedAt: RECEIVED_AT,
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    expect(deleteBody).toHaveBeenCalledWith(BODY_KEY);
  });

  test("failed for anything else: its body deleted, nothing recorded as OneUptime's loss", async () => {
    const job: FakeJob = fakeJob({ attemptsMade: 2 });
    const error: Error = new Error("Invalid resourceSpans format");

    expect(await settle(job, error)).toBe(error);
    expect(recordLoss).not.toHaveBeenCalled();
    expect(deleteBody).toHaveBeenCalledWith(BODY_KEY);
  });

  test("a session replay job's chunk is deleted from its own store", async () => {
    const job: FakeJob = fakeJob({
      attemptsMade: 2,
      jobData: jobData({
        type: TelemetryType.SessionReplay,
        bodyKey: "replay:chunk:k1",
      }),
    });

    await settle(job, new Error("Invalid chunk"));

    expect(deleteReplayBody).toHaveBeenCalledWith("replay:chunk:k1");
    expect(deleteBody).not.toHaveBeenCalled();
  });
});

describe("an attempt that is not the last", () => {
  test("fails as it is, its body kept for the retry - even when ClickHouse refused it", async () => {
    const job: FakeJob = fakeJob({ attemptsMade: 0 });
    const error: FanInInsertError = storageRefusal();

    expect(await settle(job, error)).toBe(error);
    expect(recordLoss).not.toHaveBeenCalled();
    expect(deleteBody).not.toHaveBeenCalled();
  });
});

describe("getReceivedAt", () => {
  test("is when the batch arrived, from the job's data, or else when it was queued", () => {
    expect(
      getReceivedAt(fakeJob({}) as unknown as QueueJob, jobData()),
    ).toEqual(RECEIVED_AT);
    expect(
      getReceivedAt(
        fakeJob({}) as unknown as QueueJob,
        jobData({ ingestionTimestamp: "soon" as unknown as Date }),
      ),
    ).toEqual(RECEIVED_AT);
  });
});

describe("which jobs' rows may be held", () => {
  test("bulk telemetry and session replay; never monitoring work", () => {
    expect(mayHoldRowsOf(QueueName.Telemetry)).toBe(true);
    expect(mayHoldRowsOf(QueueName.SessionReplay)).toBe(true);
    expect(mayHoldRowsOf(QueueName.MonitorIngest)).toBe(false);
    expect(mayHoldRowsOf(QueueName.TelemetryMonitorEvaluation)).toBe(false);
  });

  test("a Telemetry job's ingest runs where its rows may be held; a MonitorIngest worker's does not", async () => {
    processTracesFromQueue.mockImplementation(async () => {
      rowsMayBeHeldWhenProcessed = mayRowsBeHeld();
    });

    await handlers[QueueName.Telemetry]!(
      { ...fakeJob({}), data: jobData() },
      "lock-token",
    );
    expect(rowsMayBeHeldWhenProcessed).toBe(true);

    await handlers[QueueName.MonitorIngest]!(
      { ...fakeJob({}), data: jobData() },
      "lock-token",
    );
    expect(rowsMayBeHeldWhenProcessed).toBe(false);
  });
});
