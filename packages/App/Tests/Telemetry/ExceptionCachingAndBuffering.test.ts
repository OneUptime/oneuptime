import ExceptionUtil, {
  DEFAULT_EXCEPTION_UPSERT_FLUSH_MS,
  EXCEPTION_UPSERT_FLUSH_MS_ENV,
  EXCEPTION_UPSERT_MAX_PENDING_ENV,
  ExceptionOccurrenceBuffer,
  MAX_MERGED_EXCEPTIONS_PER_PROJECT,
  TelemetryExceptionPayload,
  clearExistingV1FingerprintCache,
  clearMergedExceptionsCache,
} from "../../FeatureSet/Telemetry/Utils/Exception";
import TelemetryExceptionService from "Common/Server/Services/TelemetryExceptionService";
import TelemetryExceptionActivityService from "Common/Server/Services/TelemetryExceptionActivityService";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const PROJECT_A: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000011",
);
const PROJECT_B: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000022",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000000011",
);

interface QueryCall {
  sql: string;
  params: Array<unknown>;
}

function makeOccurrence(
  fingerprint: string,
  overrides: Partial<TelemetryExceptionPayload> = {},
): TelemetryExceptionPayload {
  return {
    fingerprint,
    projectId: PROJECT_A,
    primaryEntityId: SERVICE_ID,
    primaryEntityType: ServiceType.OpenTelemetry,
    exceptionType: "TypeError",
    message: `boom ${fingerprint}`,
    stackTrace: "TypeError: boom\n    at run (app.ts:10:1)",
    environment: "production",
    release: "1.0.0",
    unhandled: false,
    occurredAt: new Date(Date.now() - 10_000),
    ...overrides,
  };
}

describe("Exception merge cache and ExceptionOccurrenceBuffer (#11741)", () => {
  let calls: Array<QueryCall>;
  let prevFlushMs: string | undefined;
  let prevMaxPending: string | undefined;
  let prevJestWorkerId: string | undefined;

  function mergedLookups(): Array<QueryCall> {
    return calls.filter((c: QueryCall): boolean => {
      return c.sql.includes('"mergedIntoTelemetryExceptionId" IS NOT NULL');
    });
  }

  function upserts(): Array<QueryCall> {
    return calls.filter((c: QueryCall): boolean => {
      return c.sql.includes("INSERT INTO");
    });
  }

  beforeEach(() => {
    prevFlushMs = process.env[EXCEPTION_UPSERT_FLUSH_MS_ENV];
    prevMaxPending = process.env[EXCEPTION_UPSERT_MAX_PENDING_ENV];
    prevJestWorkerId = process.env["JEST_WORKER_ID"];

    calls = [];
    clearExistingV1FingerprintCache();
    clearMergedExceptionsCache();
    ExceptionOccurrenceBuffer.reset();
    TelemetryExceptionService.clearGroupFingerprints();

    jest.spyOn(TelemetryExceptionService, "getRepository").mockReturnValue({
      manager: {
        query: async (
          sql: string,
          params: Array<unknown>,
        ): Promise<unknown> => {
          calls.push({ sql, params });
          return [];
        },
      },
    } as never);

    jest
      .spyOn(TelemetryExceptionActivityService, "record")
      .mockResolvedValue(0 as never);
    jest.spyOn(logger, "warn").mockImplementation(() => {});
  });

  afterEach(() => {
    ExceptionOccurrenceBuffer.reset();
    clearExistingV1FingerprintCache();
    clearMergedExceptionsCache();
    TelemetryExceptionService.clearGroupFingerprints();

    if (prevFlushMs === undefined) {
      delete process.env[EXCEPTION_UPSERT_FLUSH_MS_ENV];
    } else {
      process.env[EXCEPTION_UPSERT_FLUSH_MS_ENV] = prevFlushMs;
    }

    if (prevMaxPending === undefined) {
      delete process.env[EXCEPTION_UPSERT_MAX_PENDING_ENV];
    } else {
      process.env[EXCEPTION_UPSERT_MAX_PENDING_ENV] = prevMaxPending;
    }

    if (prevJestWorkerId === undefined) {
      delete process.env["JEST_WORKER_ID"];
    } else {
      process.env["JEST_WORKER_ID"] = prevJestWorkerId;
    }

    jest.restoreAllMocks();
  });

  test("defaults to 3s flush interval in production", () => {
    delete process.env[EXCEPTION_UPSERT_FLUSH_MS_ENV];
    delete process.env["JEST_WORKER_ID"];
    expect(ExceptionOccurrenceBuffer.getFlushIntervalMs()).toBe(
      DEFAULT_EXCEPTION_UPSERT_FLUSH_MS,
    );
  });

  test("resolveMergedExceptions caches zero-merge projects so subsequent batches make 0 Postgres SELECTs, and invalidates per project on forgetGroupFingerprints", async () => {
    await ExceptionUtil.resolveMergedExceptions([
      makeOccurrence("fp-1", { projectId: PROJECT_A }),
      makeOccurrence("fp-2", { projectId: PROJECT_B }),
    ]);
    expect(mergedLookups()).toHaveLength(2);

    // Subsequent batches — even with brand-new fingerprints — make 0 Postgres SELECTs.
    await ExceptionUtil.resolveMergedExceptions([
      makeOccurrence("fp-unseen-a", { projectId: PROJECT_A }),
      makeOccurrence("fp-unseen-b", { projectId: PROJECT_B }),
    ]);
    expect(mergedLookups()).toHaveLength(2);

    // Invalidating PROJECT_A forces a re-read for PROJECT_A only; PROJECT_B stays cached.
    await TelemetryExceptionService.forgetGroupFingerprints([PROJECT_A]);
    await ExceptionUtil.resolveMergedExceptions([
      makeOccurrence("fp-unseen-a2", { projectId: PROJECT_A }),
      makeOccurrence("fp-unseen-b2", { projectId: PROJECT_B }),
    ]);
    expect(mergedLookups()).toHaveLength(3);
    expect(mergedLookups()[2]!.params[0]).toBe(PROJECT_A.toString());
  });

  test("overflow projects (> MAX_MERGED_EXCEPTIONS_PER_PROJECT) fall back to fingerprint ANY($2::text[]) with per-fingerprint memo", async () => {
    jest.spyOn(TelemetryExceptionService, "getRepository").mockReturnValue({
      manager: {
        query: async (
          sql: string,
          params: Array<unknown>,
        ): Promise<unknown> => {
          calls.push({ sql, params });
          if (sql.includes("LIMIT $2")) {
            return Array.from(
              { length: MAX_MERGED_EXCEPTIONS_PER_PROJECT + 1 },
              (_v: unknown, idx: number) => {
                return {
                  fingerprint: `m-${idx}`,
                  primaryEntityId: SERVICE_ID.toString(),
                  survivorPrimaryEntityId: SERVICE_ID.toString(),
                  survivorFingerprint: "surv",
                };
              },
            );
          }
          if (sql.includes('m."fingerprint" = ANY($2::text[])')) {
            return [
              {
                fingerprint: "fp-merged",
                primaryEntityId: SERVICE_ID.toString(),
                survivorPrimaryEntityId: SERVICE_ID.toString(),
                survivorFingerprint: "fp-survivor",
              },
            ];
          }
          return [];
        },
      },
    } as never);

    const first: Map<string, unknown> =
      await ExceptionUtil.resolveMergedExceptions([
        makeOccurrence("fp-merged"),
      ]);
    expect(first.size).toBe(1);
    expect(mergedLookups()).toHaveLength(2); // project probe + ANY($2)

    // Repeat of the same fingerprint hits the per-fingerprint memo (0 new queries).
    const second: Map<string, unknown> =
      await ExceptionUtil.resolveMergedExceptions([
        makeOccurrence("fp-merged"),
      ]);
    expect(second.size).toBe(1);
    expect(mergedLookups()).toHaveLength(2);
  });

  test("brand-new fingerprints upsert immediately while hot known-active occurrences coalesce in ExceptionOccurrenceBuffer until flush()", async () => {
    process.env[EXCEPTION_UPSERT_FLUSH_MS_ENV] = "5000";
    process.env[EXCEPTION_UPSERT_MAX_PENDING_ENV] = "500";

    const t1: Date = new Date(Date.now() - 30_000);
    const t2: Date = new Date(Date.now() - 20_000);
    const t3: Date = new Date(Date.now() - 5_000);

    // 1. Unseen fingerprint -> immediate Postgres INSERT ... ON CONFLICT.
    await ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch([
      makeOccurrence("fp-hot", { occurredAt: t1, release: "1.0.0" }),
    ]);
    expect(upserts()).toHaveLength(1);
    expect(upserts()[0]!.params[8]).toBe(1);
    expect(ExceptionOccurrenceBuffer.getPendingRowCount()).toBe(0);

    // 2. Error storm on the same known-active fingerprint -> coalesced in memory, 0 immediate Postgres writes.
    await ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch([
      makeOccurrence("fp-hot", {
        occurredAt: t2,
        release: "1.0.1",
        unhandled: true,
      }),
      makeOccurrence("fp-hot", { occurredAt: t2 }),
    ]);
    await ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch([
      makeOccurrence("fp-hot", { occurredAt: t3, release: "1.0.2" }),
    ]);
    expect(upserts()).toHaveLength(1);
    expect(ExceptionOccurrenceBuffer.getPendingRowCount()).toBe(1);
    expect(ExceptionOccurrenceBuffer.getPendingDeltaCount()).toBe(3);

    // 3. Brand-new second fingerprint STILL flushes immediately without waiting for the buffer.
    await ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch([
      makeOccurrence("fp-brand-new", { occurredAt: t3 }),
    ]);
    expect(upserts()).toHaveLength(2);
    expect(upserts()[1]!.params[2]).toBe("fp-brand-new");

    // 4. Flushing the buffer sends ONE coalesced upsert carrying sum=3, latest release=1.0.2, unhandled=true.
    await ExceptionOccurrenceBuffer.flush();
    expect(upserts()).toHaveLength(3);
    const flushedParams: Array<unknown> = upserts()[2]!.params;
    expect(flushedParams[2]).toBe("fp-hot");
    expect(flushedParams[6]).toEqual(t2);
    expect(flushedParams[7]).toEqual(t3);
    expect(flushedParams[8]).toBe(3);
    expect(flushedParams[10]).toBe("1.0.2");
    expect(flushedParams[13]).toBe(true);
    expect(ExceptionOccurrenceBuffer.getPendingRowCount()).toBe(0);
  });

  test("threshold flush triggers automatically when pending deltas reach TELEMETRY_EXCEPTION_UPSERT_MAX_PENDING", async () => {
    process.env[EXCEPTION_UPSERT_FLUSH_MS_ENV] = "60000";
    process.env[EXCEPTION_UPSERT_MAX_PENDING_ENV] = "3";

    await ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch([
      makeOccurrence("fp-threshold"),
    ]);
    expect(upserts()).toHaveLength(1);

    await ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch([
      makeOccurrence("fp-threshold"),
      makeOccurrence("fp-threshold"),
      makeOccurrence("fp-threshold"),
    ]);

    // Wait one tick for the async threshold flush to settle.
    await ExceptionOccurrenceBuffer.flush();
    expect(upserts()).toHaveLength(2);
    expect(upserts()[1]!.params[8]).toBe(3);
  });

  test("bumping project generation (resolve/archive/merge) invalidates known-active status so the next occurrence flushes immediately", async () => {
    process.env[EXCEPTION_UPSERT_FLUSH_MS_ENV] = "60000";

    // First batch marks fp-regress as known-active under generation G0.
    await ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch([
      makeOccurrence("fp-regress"),
    ]);
    expect(upserts()).toHaveLength(1);

    // User resolves the exception -> TelemetryExceptionService bumps project generation to G1.
    await TelemetryExceptionService.forgetGroupFingerprints([PROJECT_A]);

    // Next occurrence bypasses buffer and flushes immediately to reopen as Regressed.
    await ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch([
      makeOccurrence("fp-regress"),
    ]);
    expect(upserts()).toHaveLength(2);
    expect(ExceptionOccurrenceBuffer.getPendingRowCount()).toBe(0);
  });
});
