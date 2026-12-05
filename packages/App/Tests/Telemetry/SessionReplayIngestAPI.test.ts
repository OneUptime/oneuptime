import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import { EventEmitter } from "events";
import fs from "fs";
import os from "os";
import path from "path";
import ObjectID from "Common/Types/ObjectID";
import StatusCode from "Common/Types/API/StatusCode";
import { JSONObject } from "Common/Types/JSON";
import {
  MAX_SESSION_REPLAY_CHUNK_BYTES,
  MAX_SESSION_REPLAY_CHUNKS_PER_SESSION,
  SESSION_REPLAY_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_CONTENT_TYPE,
  SESSION_REPLAY_LEGACY_CONTENT_TYPE,
  SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_MOBILE_RECORDER_CAPABILITIES,
  SESSION_REPLAY_RECORDER_KIND_HEADER,
  SESSION_REPLAY_WIRE_VERSION,
  SessionReplayChunkEnvelope,
} from "Common/Types/Rum/SessionReplay";
import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";
import SessionReplayTriggerReason from "Common/Types/Rum/SessionReplayTriggerReason";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import zlib from "zlib";
import SessionReplayWireEncoding from "Common/Utils/Rum/SessionReplayWireEncoding";
import * as BrowserRecorderManifest from "../../FeatureSet/BrowserRecorder/Manifest";

/*
 * Capture every handler registered per route so the middleware ORDER can be
 * asserted, not just the terminal handler. The order matters: auth reads
 * headers only and has to run BEFORE the body reader (so an unauthenticated
 * client cannot make this process buffer 2 MiB per request - audit finding
 * ingest-2), the body reader before the metrics (which meter the body), and
 * all of them before the gate (which needs req.projectId and req.body).
 */
const registeredPostHandlers: Record<string, Array<unknown>> = {};
const registeredGetHandlers: Record<string, Array<unknown>> = {};

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return {
          post: (uri: string, ...handlers: Array<unknown>) => {
            registeredPostHandlers[uri] = handlers;
          },
          get: (uri: string, ...handlers: Array<unknown>) => {
            registeredGetHandlers[uri] = handlers;
          },
        };
      },
    },
    headerValueToString: (value: unknown): string | undefined => {
      if (typeof value === "string") {
        return value;
      }
      if (Array.isArray(value)) {
        return value[0] as string | undefined;
      }
      return undefined;
    },
  };
});

const authMiddleware: unknown = jest.fn();

/*
 * forSurface returns the SAME sentinel the route table used to get from
 * isAuthorizedServiceMiddleware, so the ordering assertions further down keep
 * measuring what they always measured. Which surface each route names is
 * pinned separately, by TelemetryIngestSurfaceWiring.test.ts.
 */
jest.mock("Common/Server/Middleware/TelemetryIngest", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: authMiddleware,
      forSurface: jest.fn(() => {
        return authMiddleware;
      }),
    },
  };
});

const ingestionDisabledMiddleware: unknown = jest.fn();

jest.mock("Common/Server/Middleware/TelemetryIngestionDisabled", () => {
  return {
    __esModule: true,
    default: {
      middleware: ingestionDisabledMiddleware,
      isDisabled: jest.fn().mockReturnValue(false),
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEmptySuccessResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn(),
  };
});

jest.mock("Common/Server/Utils/Telemetry/CaptureSpan", () => {
  return {
    __esModule: true,
    default: () => {
      return (): void => {
        // No-op decorator: the real one needs a live tracer provider.
      };
    },
  };
});

jest.mock("Common/Server/Utils/Telemetry/AppMetrics", () => {
  const counter: { add: unknown } = { add: jest.fn() };
  const histogram: { record: unknown } = { record: jest.fn() };

  return {
    __esModule: true,
    default: {
      getIngestCounter: () => {
        return counter;
      },
      getIngestDuration: () => {
        return histogram;
      },
      getIngestPayloadBytes: () => {
        return histogram;
      },
    },
  };
});

jest.mock("Common/Server/Utils/SessionReplay/SessionReplayGateCache", () => {
  return {
    __esModule: true,
    default: {
      getPolicy: jest.fn(),
      isOriginAllowed: jest.fn().mockReturnValue(true),
      markProjectDisabled: jest.fn(),
      clearCache: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/TelemetryIngestionKeyService", () => {
  return {
    __esModule: true,
    default: {
      getPolicyFromSecretKey: jest.fn(),
      getProjectIdFromSecretKey: jest.fn(),
      markUsed: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/RumApplicationService", () => {
  return {
    __esModule: true,
    default: {
      markSessionReplayChunkReceived: jest.fn(),
      updateLastSeen: jest.fn(),
      markSessionReplayBudgetExceeded: jest.fn(),
    },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/SessionReplayIngestService",
  () => {
    return {
      __esModule: true,
      default: {
        gateChunkRequest: jest.fn(),
        getInlineStagingMaxBytes: () => {
          return 65536;
        },
        isUnprocessableParseError: (error: string): boolean => {
          return (
            error === "snapshot-too-large" ||
            error === "chunk-offset-out-of-bounds"
          );
        },
        recordRefusedFrames: jest.fn(),
      },
      SessionReplayGateOutcome: {
        Accepted: "accepted",
        Stop: "stop",
        Refused: "refused",
        OriginRefused: "origin-refused",
        RateLimited: "rate-limited",
        StorageUnavailable: "storage-unavailable",
      },
    };
  },
);

jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: {
        addSessionReplayIngestJob: jest.fn(),
      },
    };
  },
);

import Response from "Common/Server/Utils/Response";
import RumApplicationService from "Common/Server/Services/RumApplicationService";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import {
  MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
  TelemetryIngestionKeyRefusalReason,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyGuard";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import SessionReplayIngestService, {
  SessionReplayGateOutcome,
} from "../../FeatureSet/Telemetry/Services/SessionReplayIngestService";
import TelemetryQueueService from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import SessionReplayRequestMiddleware from "../../FeatureSet/Telemetry/Middleware/SessionReplayRequestMiddleware";
import SessionReplayEnvelopeParser, {
  ParsedSessionReplayFrame,
  SessionReplayParseResult,
} from "../../FeatureSet/Telemetry/Utils/SessionReplayEnvelopeParser";
// Importing the router module registers the routes on the mocked router.
import "../../FeatureSet/Telemetry/API/SessionReplayIngest";

type MockedFn = ReturnType<typeof jest.fn>;

const gateMock: MockedFn =
  SessionReplayIngestService.gateChunkRequest as unknown as MockedFn;
const recordRefusedFramesMock: MockedFn =
  SessionReplayIngestService.recordRefusedFrames as unknown as MockedFn;
const addJobMock: MockedFn =
  TelemetryQueueService.addSessionReplayIngestJob as unknown as MockedFn;
const sendJsonMock: MockedFn =
  Response.sendJsonObjectResponse as unknown as MockedFn;
const markChunkReceivedMock: MockedFn =
  RumApplicationService.markSessionReplayChunkReceived as unknown as MockedFn;
const markBudgetExceededMock: MockedFn =
  RumApplicationService.markSessionReplayBudgetExceeded as unknown as MockedFn;
const updateLastSeenMock: MockedFn =
  RumApplicationService.updateLastSeen as unknown as MockedFn;

const PROJECT_ID: ObjectID = ObjectID.generate();
const RUM_APPLICATION_ID: ObjectID = ObjectID.generate();
const APP_IDENTIFIER: string = "checkout-web";

const CHUNK_ROUTE: string = "/session-replay/v1/chunk";

interface FakeResponse {
  statusCode: number;
  headers: Record<string, string>;
  ended: boolean;
  body: unknown;
  /* Express guarantees res.locals; the route stashes the gate reason on it. */
  locals: Record<string, unknown>;
  setHeader: (name: string, value: string) => void;
  status: (code: number) => FakeResponse;
  end: () => void;
  json: (body: unknown) => void;
  on: (event: string, listener: () => void) => void;
  sendFile: (filePath: string, callback: (error?: Error) => void) => void;
  sentFilePath: string | null;
  headersSent: boolean;
}

function buildResponse(): FakeResponse {
  const res: FakeResponse = {
    statusCode: 0,
    headers: {},
    ended: false,
    body: undefined,
    locals: {},
    sentFilePath: null,
    headersSent: false,
    setHeader: (name: string, value: string): void => {
      res.headers[name] = value;
    },
    status: (code: number): FakeResponse => {
      res.statusCode = code;
      return res;
    },
    end: (): void => {
      res.ended = true;
      res.headersSent = true;
    },
    json: (body: unknown): void => {
      res.body = body;
      res.headersSent = true;
    },
    on: (): void => {
      // Metric listeners are not exercised here.
    },
    sendFile: (filePath: string, callback: (error?: Error) => void): void => {
      res.sentFilePath = filePath;
      res.headersSent = true;
      callback();
    },
  };

  return res;
}

function buildEnvelope(
  overrides?: Partial<SessionReplayChunkEnvelope>,
): SessionReplayChunkEnvelope {
  return {
    v: SESSION_REPLAY_WIRE_VERSION,
    appIdentifier: APP_IDENTIFIER,
    sessionId: "a".repeat(32),
    tabId: "b".repeat(16),
    chunkIndex: 0,
    sessionStartUnixMs: 1_800_000_000_000,
    clientSendUnixMs: 1_800_000_015_000,
    chunkStartOffsetMs: 0,
    chunkEndOffsetMs: 15_000,
    eventCount: 4,
    hasFullSnapshot: true,
    isFinal: false,
    recorderKind: "dom",
    schemaVersion: 1,
    rrwebVersion: "2.1.0",
    recorderVersion: "1.0.0",
    maskingMode: SessionReplayMaskingMode.MaskAllText,
    consentState: "Granted",
    triggerReason: SessionReplayTriggerReason.Error,
    payloadEncoding: "gzip",
    payloadBytes: 0,
    url: "https://shop.example.com/checkout",
    signals: {
      errorCount: 0,
      rageClickCount: 0,
      deadClickCount: 0,
      errorClickCount: 0,
      refreshRageCount: 0,
      routeCount: 0,
    },
    fidelityNotices: [],
    droppedEvents: 0,
    flushFailures: 0,
    ...overrides,
  };
}

function buildBody(overrides?: Partial<SessionReplayChunkEnvelope>): Buffer {
  const payload: Buffer = zlib.gzipSync(
    new Uint8Array(Buffer.from(JSON.stringify([{ type: 2, data: {} }]))),
  );

  const envelope: SessionReplayChunkEnvelope = buildEnvelope({
    ...overrides,
    payloadBytes: payload.length,
  });

  return Buffer.concat([
    new Uint8Array(Buffer.from(`${JSON.stringify(envelope)}\n`)),
    new Uint8Array(payload),
  ]);
}

async function invokeChunkRoute(data: {
  body: unknown;
  headers?: Record<string, string>;
  resolvedClientOrigin?: string;
}): Promise<{ res: FakeResponse; nextError: Error | undefined }> {
  const handlers: Array<unknown> = registeredPostHandlers[CHUNK_ROUTE]!;

  const handler: (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ) => Promise<void> = handlers[handlers.length - 1] as (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ) => Promise<void>;

  const res: FakeResponse = buildResponse();

  let nextError: Error | undefined = undefined;

  const next: NextFunction = ((err?: Error): void => {
    nextError = err;
  }) as NextFunction;

  const req: Record<string, unknown> = {
    body: data.body,
    projectId: PROJECT_ID,
    headers: {
      [SESSION_REPLAY_APP_IDENTIFIER_HEADER]: APP_IDENTIFIER,
      origin: "https://shop.example.com",
      ...(data.headers || {}),
    },
    query: {},
  };

  if (data.resolvedClientOrigin !== undefined) {
    req["resolvedClientOrigin"] = data.resolvedClientOrigin;
  }

  await handler(
    req as unknown as ExpressRequest,
    res as unknown as ExpressResponse,
    next,
  );

  return { res, nextError };
}

/* Status code as observed through either response path. */
function getStatus(res: FakeResponse): number {
  if (res.statusCode) {
    return res.statusCode;
  }

  const call: Array<unknown> | undefined = sendJsonMock.mock.calls[
    sendJsonMock.mock.calls.length - 1
  ] as Array<unknown> | undefined;

  if (!call) {
    return 0;
  }

  const options: { statusCode?: StatusCode } | undefined = call[3] as
    | { statusCode?: StatusCode }
    | undefined;

  return options?.statusCode ? options.statusCode.toNumber() : 200;
}

describe("POST /session-replay/v1/chunk", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    addJobMock.mockResolvedValue(undefined as never);
    markChunkReceivedMock.mockResolvedValue(undefined as never);
    markBudgetExceededMock.mockResolvedValue(undefined as never);
    updateLastSeenMock.mockResolvedValue(undefined as never);
    gateMock.mockResolvedValue({
      outcome: SessionReplayGateOutcome.Accepted,
      directive: "continue",
      configEpoch: 99,
      reason: "accepted",
      policy: { samplePercentage: 100, rumApplicationId: RUM_APPLICATION_ID },
    } as never);
  });

  test("registers the chunk route behind the shared auth middleware, verbatim", () => {
    const handlers: Array<unknown> = registeredPostHandlers[CHUNK_ROUTE]!;

    expect(handlers).toBeDefined();
    /*
     * The auth middleware must be the shared one, not a hand-rolled key
     * lookup: it is what reads the token from headers only and resolves it
     * behind the bounded positive/negative cache.
     */
    expect(handlers).toContain(authMiddleware);
    expect(handlers).toContain(ingestionDisabledMiddleware);
    expect(handlers).toContain(SessionReplayRequestMiddleware.parseBody);

    /*
     * Auth before the body reader (ingest-2): an unauthenticated request is
     * answered 401 without a single body byte being buffered or metered.
     * The byte cap in parseBody still bounds every authenticated body.
     */
    expect(handlers.indexOf(ingestionDisabledMiddleware)).toBeLessThan(
      handlers.indexOf(authMiddleware),
    );
    expect(handlers.indexOf(authMiddleware)).toBeLessThan(
      handlers.indexOf(SessionReplayRequestMiddleware.parseBody),
    );
    expect(
      handlers.indexOf(SessionReplayRequestMiddleware.parseBody),
    ).toBeLessThan(handlers.length - 1);
  });

  test("answers 202 only AFTER the enqueue succeeds", async () => {
    let enqueuedBeforeResponse: boolean = false;

    addJobMock.mockImplementation(async (): Promise<void> => {
      enqueuedBeforeResponse = sendJsonMock.mock.calls.length === 0;
    });

    const { res } = await invokeChunkRoute({ body: buildBody() });

    expect(addJobMock).toHaveBeenCalledTimes(1);
    expect(enqueuedBeforeResponse).toBe(true);
    expect(getStatus(res)).toBe(202);
  });

  test("answers 503 and never 202 when staging fails", async () => {
    addJobMock.mockRejectedValue(new Error("redis down") as never);

    const { res, nextError } = await invokeChunkRoute({ body: buildBody() });

    expect(getStatus(res)).toBe(503);
    expect(nextError).toBeUndefined();

    const payload: JSONObject = sendJsonMock.mock
      .calls[0]![2] as unknown as JSONObject;

    expect(payload["directive"]).toBe("throttle");
    expect(payload["retryAfterSeconds"]).toBeDefined();
    expect(payload["reason"]).toBe("staging-failed");
  });

  test("answers 204 with a stop directive when the gate says stop", async () => {
    gateMock.mockResolvedValue({
      outcome: SessionReplayGateOutcome.Stop,
      directive: "stop",
      configEpoch: 7,
      reason: "not-enabled",
    } as never);

    const { res } = await invokeChunkRoute({ body: buildBody() });

    expect(res.statusCode).toBe(204);
    expect(res.ended).toBe(true);
    /* 204 carries no body, so the directive rides in a header. */
    expect(res.headers["x-oneuptime-replay-directive"]).toBe("stop");
    expect(res.headers["x-oneuptime-replay-config-epoch"]).toBe("7");
    /*
     * The WHY rides alongside the directive. Without it, "stop" is
     * indistinguishable silence: a customer cannot tell a disabled app from
     * an exhausted budget from an unsampled session.
     */
    expect(res.headers["x-oneuptime-replay-reason"]).toBe("not-enabled");
    expect(addJobMock).not.toHaveBeenCalled();
  });

  /*
   * Audit finding ingest-5. The route used to stamp "last chunk received"
   * right after the enqueue, so the Dashboard reported recordings arriving
   * while every one of them was being dropped in the worker. The stamp now
   * belongs to the worker, after the ClickHouse flush acknowledges.
   */
  test("does NOT stamp last-chunk-received on the accept path - the worker does, after the flush", async () => {
    const { res } = await invokeChunkRoute({ body: buildBody() });

    expect(getStatus(res)).toBe(202);
    expect(markChunkReceivedMock).not.toHaveBeenCalled();
    expect(markBudgetExceededMock).not.toHaveBeenCalled();
  });

  /*
   * REGRESSION: github.com/OneUptime/oneuptime/issues/3527.
   *
   * updateLastSeen used to be reachable only from the OTel ingest path, so an
   * application instrumented with the replay snippet alone was flipped to
   * "disconnected" by markDisconnectedApplications fifteen minutes after
   * whatever OTel batch last touched it - while its recorders were posting
   * chunks to this very route. The Dashboard showed "Disconnected" and a Last
   * Seen days old, which is what somebody reads before concluding their
   * install is broken.
   */
  test("an accepted chunk keeps the RUM application connected", async () => {
    const { res } = await invokeChunkRoute({ body: buildBody() });

    expect(getStatus(res)).toBe(202);
    expect(updateLastSeenMock).toHaveBeenCalledTimes(1);
    expect(updateLastSeenMock).toHaveBeenCalledWith(RUM_APPLICATION_ID);
  });

  /*
   * Liveness is written AFTER the enqueue, for the same reason recording
   * health is: a chunk that could not be staged did not land, and a 503 that
   * still refreshed lastSeenAt would report a storage outage as health.
   */
  test("does not refresh liveness when staging failed", async () => {
    addJobMock.mockRejectedValue(new Error("redis down") as never);

    const { res } = await invokeChunkRoute({ body: buildBody() });

    expect(getStatus(res)).toBe(503);
    expect(updateLastSeenMock).not.toHaveBeenCalled();
  });

  test("a refused chunk does not refresh liveness", async () => {
    gateMock.mockResolvedValue({
      outcome: SessionReplayGateOutcome.Stop,
      directive: "stop",
      configEpoch: 7,
      reason: "not-sampled",
      policy: { samplePercentage: 0, rumApplicationId: RUM_APPLICATION_ID },
    } as never);

    const { res } = await invokeChunkRoute({ body: buildBody() });

    expect(res.statusCode).toBe(204);
    expect(updateLastSeenMock).not.toHaveBeenCalled();
  });

  /*
   * A liveness write that throws must never reach the response. It is
   * bookkeeping; the chunk has already been staged.
   */
  test("a failed liveness write still answers 202", async () => {
    updateLastSeenMock.mockRejectedValue(new Error("postgres down") as never);

    const { res } = await invokeChunkRoute({ body: buildBody() });

    expect(getStatus(res)).toBe(202);
  });

  test("records budget exhaustion on the application so the Dashboard can explain the silence", async () => {
    gateMock.mockResolvedValue({
      outcome: SessionReplayGateOutcome.Stop,
      directive: "stop",
      configEpoch: 7,
      reason: "app-monthly-budget-exhausted",
      policy: { samplePercentage: 100, rumApplicationId: RUM_APPLICATION_ID },
    } as never);

    const { res } = await invokeChunkRoute({ body: buildBody() });

    expect(res.statusCode).toBe(204);
    expect(res.headers["x-oneuptime-replay-reason"]).toBe(
      "app-monthly-budget-exhausted",
    );
    expect(markBudgetExceededMock).toHaveBeenCalledWith(RUM_APPLICATION_ID);
    /* A refused chunk is not a received recording. */
    expect(markChunkReceivedMock).not.toHaveBeenCalled();
  });

  /*
   * Running past the per-session chunk cap is a normal end-of-session
   * condition for a long-lived tab, decided by the GATE per frame (audit
   * findings ingest-3 and ingest-4): the parser no longer rejects the index,
   * so the orderly 204 + "stop" comes from the gate like every other refusal,
   * and a request whose every frame is over the cap stages nothing.
   */
  describe("the per-session chunk cap", () => {
    function buildTwoFrameBody(
      firstIndex: number,
      secondIndex: number,
    ): { body: Buffer; first: Buffer; second: Buffer } {
      const first: Buffer = buildBody({ chunkIndex: firstIndex });
      const second: Buffer = buildBody({ chunkIndex: secondIndex });

      return {
        body: Buffer.concat([new Uint8Array(first), new Uint8Array(second)]),
        first,
        second,
      };
    }

    test("a request entirely over the cap is answered 204 stop by the gate", async () => {
      gateMock.mockResolvedValue({
        outcome: SessionReplayGateOutcome.Stop,
        directive: "stop",
        configEpoch: 7,
        reason: "session-chunk-cap",
        policy: { samplePercentage: 100, rumApplicationId: RUM_APPLICATION_ID },
      } as never);

      const { res } = await invokeChunkRoute({
        body: buildBody({ chunkIndex: MAX_SESSION_REPLAY_CHUNKS_PER_SESSION }),
      });

      expect(res.statusCode).toBe(204);
      expect(res.headers["x-oneuptime-replay-directive"]).toBe("stop");
      expect(res.headers["x-oneuptime-replay-reason"]).toBe(
        "session-chunk-cap",
      );
      expect(addJobMock).not.toHaveBeenCalled();

      /* The gate saw the over-cap index and every frame counted as over it. */
      const gateInput: JSONObject = gateMock.mock.calls[0]![0] as JSONObject;
      expect(gateInput["maxChunkIndex"]).toBe(
        MAX_SESSION_REPLAY_CHUNKS_PER_SESSION,
      );
      expect(gateInput["overCapChunkCount"]).toBe(1);
    });

    test("a request straddling the cap stages the frames under it and answers 202 with a stop", async () => {
      gateMock.mockResolvedValue({
        outcome: SessionReplayGateOutcome.Accepted,
        directive: "stop",
        configEpoch: 7,
        reason: "session-chunk-cap",
        policy: { samplePercentage: 100, rumApplicationId: RUM_APPLICATION_ID },
      } as never);

      const { body, first } = buildTwoFrameBody(
        MAX_SESSION_REPLAY_CHUNKS_PER_SESSION - 1,
        MAX_SESSION_REPLAY_CHUNKS_PER_SESSION,
      );

      const { res } = await invokeChunkRoute({ body });

      expect(getStatus(res)).toBe(202);

      const payload: JSONObject = sendJsonMock.mock
        .calls[0]![2] as unknown as JSONObject;
      expect(payload["directive"]).toBe("stop");
      expect(payload["reason"]).toBe("session-chunk-cap");

      /* Only the frame under the cap is staged, byte for byte. */
      const args: JSONObject = addJobMock.mock.calls[0]![0] as JSONObject;
      expect((args["body"] as Buffer).toString("base64")).toBe(
        first.toString("base64"),
      );

      const gateInput: JSONObject = gateMock.mock.calls[0]![0] as JSONObject;
      expect(gateInput["maxChunkIndex"]).toBe(
        MAX_SESSION_REPLAY_CHUNKS_PER_SESSION - 1,
      );
      expect(gateInput["chunkCount"]).toBe(1);
      expect(gateInput["overCapChunkCount"]).toBe(1);
      /* Budgets are charged for what is staged, not for what is refused. */
      expect(gateInput["payloadBytes"]).toBe(first.length);
    });

    test("a missing chunkIndex is a malformed frame, never 'session-chunk-cap'", async () => {
      const envelope: Record<string, unknown> = { ...buildEnvelope() };
      delete envelope["chunkIndex"];

      const payload: Buffer = zlib.gzipSync(
        new Uint8Array(Buffer.from(JSON.stringify([{ type: 2, data: {} }]))),
      );
      envelope["payloadBytes"] = payload.length;

      const body: Buffer = Buffer.concat([
        new Uint8Array(Buffer.from(`${JSON.stringify(envelope)}\n`)),
        new Uint8Array(payload),
      ]);

      const { res } = await invokeChunkRoute({ body });

      expect(getStatus(res)).toBe(400);
      const rejection: JSONObject = sendJsonMock.mock
        .calls[0]![2] as unknown as JSONObject;
      expect(rejection["error"]).toBe("chunk-index-malformed");
      expect(rejection["directive"]).toBe("stop");
      expect(gateMock).not.toHaveBeenCalled();
    });
  });

  /*
   * Audit finding ingest-5 (gate half): a request asserting consent Unknown
   * under a RequireExplicit policy is refused with a reason, and WITHOUT a
   * stop, so the page that grants consent a moment later keeps recording.
   */
  test("a consent refusal is a 204 with directive continue, and the gate sees the consent states", async () => {
    gateMock.mockResolvedValue({
      outcome: SessionReplayGateOutcome.Refused,
      directive: "continue",
      configEpoch: 7,
      reason: "consent-required",
      policy: { samplePercentage: 100, rumApplicationId: RUM_APPLICATION_ID },
    } as never);

    const { res } = await invokeChunkRoute({
      body: buildBody({ consentState: "Unknown" }),
    });

    expect(res.statusCode).toBe(204);
    expect(res.headers["x-oneuptime-replay-directive"]).toBe("continue");
    expect(res.headers["x-oneuptime-replay-reason"]).toBe("consent-required");
    expect(addJobMock).not.toHaveBeenCalled();

    const gateInput: JSONObject = gateMock.mock.calls[0]![0] as JSONObject;
    expect(gateInput["consentStates"]).toEqual(["Unknown"]);
  });

  test("answers 403 for an origin that is not on the allowlist", async () => {
    gateMock.mockResolvedValue({
      outcome: SessionReplayGateOutcome.OriginRefused,
      directive: "stop",
      configEpoch: 7,
      reason: "origin-not-allowed",
    } as never);

    const { res } = await invokeChunkRoute({ body: buildBody() });

    expect(getStatus(res)).toBe(403);
    /* The WHY rides on every bodied refusal, not only the 204 header. */
    const forbiddenPayload: JSONObject = sendJsonMock.mock
      .calls[0]![2] as unknown as JSONObject;
    expect(forbiddenPayload["reason"]).toBe("origin-not-allowed");
    expect(addJobMock).not.toHaveBeenCalled();
  });

  test("answers 429 with Retry-After past the rate limit", async () => {
    gateMock.mockResolvedValue({
      outcome: SessionReplayGateOutcome.RateLimited,
      directive: "throttle",
      configEpoch: 7,
      retryAfterSeconds: 23,
      reason: "rate-limited",
    } as never);

    const { res } = await invokeChunkRoute({ body: buildBody() });

    expect(getStatus(res)).toBe(429);
    expect(res.headers["Retry-After"]).toBe("23");
    const throttledPayload: JSONObject = sendJsonMock.mock
      .calls[0]![2] as unknown as JSONObject;
    expect(throttledPayload["reason"]).toBe("rate-limited");
    expect(addJobMock).not.toHaveBeenCalled();
  });

  /*
   * Audit finding ingest-11. A 400 about the RECORDER (its wire version,
   * its application, its framing) is deterministic - the next chunk gets the
   * same answer - so the body carries directive "stop" and a stable error
   * code the recorder disables on, instead of a bare rejection it treats as
   * a per-chunk drop and retries every 15s for the life of the page.
   */
  function lastRejection(): JSONObject {
    return sendJsonMock.mock.calls[0]![2] as unknown as JSONObject;
  }

  test("rejects a request with no app identifier header, with a stop", async () => {
    const { res } = await invokeChunkRoute({
      body: buildBody(),
      headers: { [SESSION_REPLAY_APP_IDENTIFIER_HEADER]: "" },
    });

    expect(getStatus(res)).toBe(400);
    expect(lastRejection()["error"]).toBe("missing-app-identifier");
    expect(lastRejection()["directive"]).toBe("stop");
    expect(lastRejection()["reason"]).toBe("missing-app-identifier");
    expect(gateMock).not.toHaveBeenCalled();
  });

  test("rejects a frame whose appIdentifier disagrees with the header, with a stop", async () => {
    /*
     * Otherwise a client could pass the gate for a permissive application
     * and write rows attributed to a different one.
     */
    const { res } = await invokeChunkRoute({
      body: buildBody({ appIdentifier: "some-other-app" }),
    });

    expect(getStatus(res)).toBe(400);
    expect(lastRejection()["error"]).toBe("app-identifier-mismatch");
    expect(lastRejection()["directive"]).toBe("stop");
    expect(gateMock).not.toHaveBeenCalled();
  });

  describe("recorder kind and native identity consistency", () => {
    const MOBILE_APP_IDENTIFIER: string = "com.example.checkout";
    const MOBILE_APP_ORIGIN: string = `app://${MOBILE_APP_IDENTIFIER}`;

    function mobileRequestHeaders(
      overrides?: Record<string, string>,
    ): Record<string, string> {
      return {
        origin: "",
        [SESSION_REPLAY_RECORDER_KIND_HEADER]: "rn-view-tree",
        [SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER]: MOBILE_APP_IDENTIFIER,
        ...(overrides || {}),
      };
    }

    test("accepts a native frame whose request header and envelope both say rn-view-tree", async () => {
      const { res } = await invokeChunkRoute({
        body: buildBody({ recorderKind: "rn-view-tree" }),
        headers: mobileRequestHeaders(),
        resolvedClientOrigin: MOBILE_APP_ORIGIN,
      });

      expect(getStatus(res)).toBe(202);
      expect(gateMock).toHaveBeenCalledTimes(1);
      expect((gateMock.mock.calls[0]![0] as JSONObject)["origin"]).toBe(
        MOBILE_APP_ORIGIN,
      );
      expect(addJobMock).toHaveBeenCalledTimes(1);
    });

    test("native capabilities survive the complete ingest staging and parser round trip", async () => {
      const body: Buffer = buildBody({
        recorderKind: "rn-view-tree",
        capabilities: [
          ...SESSION_REPLAY_MOBILE_RECORDER_CAPABILITIES.slice().reverse(),
          "mobile-view-tree",
          "web-vitals",
          "attacker-controlled-capability",
        ],
      });

      const { res } = await invokeChunkRoute({
        body,
        headers: mobileRequestHeaders(),
        resolvedClientOrigin: MOBILE_APP_ORIGIN,
      });

      expect(getStatus(res)).toBe(202);
      expect(addJobMock).toHaveBeenCalledTimes(1);

      const stagedBody: Buffer = (addJobMock.mock.calls[0]![0] as JSONObject)[
        "body"
      ] as Buffer;
      expect(stagedBody.equals(body)).toBe(true);

      const reparsed: SessionReplayParseResult =
        SessionReplayEnvelopeParser.parse(stagedBody, APP_IDENTIFIER);
      expect(reparsed.isValid).toBe(true);

      if (!reparsed.isValid) {
        throw new Error(`Unexpected parse failure: ${reparsed.error}`);
      }

      expect(reparsed.frames[0]!.envelope.recorderKind).toBe("rn-view-tree");
      expect(reparsed.frames[0]!.envelope.capabilities).toEqual(
        SESSION_REPLAY_MOBILE_RECORDER_CAPABILITIES,
      );
    });

    test("web ingest round trips only the legacy DOM capability vocabulary", async () => {
      const body: Buffer = buildBody({
        recorderKind: "dom",
        capabilities: [
          "mobile-view-tree",
          "web-vitals",
          "click-events",
          "mobile-touch-events",
          "unknown",
        ],
      });

      const { res } = await invokeChunkRoute({ body });

      expect(getStatus(res)).toBe(202);
      const stagedBody: Buffer = (addJobMock.mock.calls[0]![0] as JSONObject)[
        "body"
      ] as Buffer;
      const reparsed: SessionReplayParseResult =
        SessionReplayEnvelopeParser.parse(stagedBody, APP_IDENTIFIER);
      expect(reparsed.isValid).toBe(true);

      if (!reparsed.isValid) {
        throw new Error(`Unexpected parse failure: ${reparsed.error}`);
      }

      expect(reparsed.frames[0]!.envelope.capabilities).toEqual([
        "click-events",
        "web-vitals",
      ]);
    });

    test("legacy chunks with no recorder-kind header continue to mean dom", async () => {
      const { res } = await invokeChunkRoute({ body: buildBody() });

      expect(getStatus(res)).toBe(202);
      expect(gateMock).toHaveBeenCalledTimes(1);
    });

    test.each([
      ["DOM", "dom"],
      ["RN-VIEW-TREE", "rn-view-tree"],
      ["rn-view-tree ", "rn-view-tree"],
      ["mobile", "rn-view-tree"],
      ["", "dom"],
    ])(
      "rejects unsupported request recorder-kind %j before policy or storage",
      async (headerKind: string, envelopeKind: string) => {
        const { res } = await invokeChunkRoute({
          body: buildBody({
            recorderKind: envelopeKind as "dom" | "rn-view-tree",
          }),
          headers: {
            [SESSION_REPLAY_RECORDER_KIND_HEADER]: headerKind,
          },
        });

        expect(getStatus(res)).toBe(400);
        expect(lastRejection()["error"]).toBe("unsupported-recorder-kind");
        expect(lastRejection()["directive"]).toBe("stop");
        expect(gateMock).not.toHaveBeenCalled();
        expect(addJobMock).not.toHaveBeenCalled();
      },
    );

    test.each([
      ["missing", undefined],
      ["empty", ""],
      ["single-label", "checkout"],
      ["path-shaped", "../checkout"],
      ["wildcard", "com.example.*"],
    ])(
      "rejects a %s mobile app identifier on rn-view-tree chunks",
      async (_name: string, identifier: string | undefined) => {
        const headers: Record<string, string> = mobileRequestHeaders();

        if (identifier === undefined) {
          delete headers[SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER];
        } else {
          headers[SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER] = identifier;
        }

        const { res } = await invokeChunkRoute({
          body: buildBody({ recorderKind: "rn-view-tree" }),
          headers,
        });

        expect(getStatus(res)).toBe(400);
        expect(lastRejection()["error"]).toBe("invalid-mobile-app-identifier");
        expect(gateMock).not.toHaveBeenCalled();
        expect(addJobMock).not.toHaveBeenCalled();
      },
    );

    test("rejects a dom envelope admitted with rn-view-tree request metadata", async () => {
      const { res } = await invokeChunkRoute({
        body: buildBody({ recorderKind: "dom" }),
        headers: mobileRequestHeaders(),
        resolvedClientOrigin: MOBILE_APP_ORIGIN,
      });

      expect(getStatus(res)).toBe(400);
      expect(lastRejection()["error"]).toBe("recorder-kind-mismatch");
      expect(gateMock).not.toHaveBeenCalled();
      expect(addJobMock).not.toHaveBeenCalled();
    });

    test("rejects an rn-view-tree envelope when the legacy absent header resolves to dom", async () => {
      const { res } = await invokeChunkRoute({
        body: buildBody({ recorderKind: "rn-view-tree" }),
      });

      expect(getStatus(res)).toBe(400);
      expect(lastRejection()["error"]).toBe("recorder-kind-mismatch");
      expect(gateMock).not.toHaveBeenCalled();
    });

    test("rejects an rn-view-tree envelope behind an explicit dom header", async () => {
      const { res } = await invokeChunkRoute({
        body: buildBody({ recorderKind: "rn-view-tree" }),
        headers: { [SESSION_REPLAY_RECORDER_KIND_HEADER]: "dom" },
      });

      expect(getStatus(res)).toBe(400);
      expect(lastRejection()["error"]).toBe("recorder-kind-mismatch");
      expect(gateMock).not.toHaveBeenCalled();
    });

    test("rejects a mixed dom/native catch-up body atomically", async () => {
      const mixedBody: Buffer = Buffer.concat([
        new Uint8Array(buildBody({ recorderKind: "rn-view-tree" })),
        new Uint8Array(buildBody({ recorderKind: "dom", chunkIndex: 1 })),
      ]);

      const { res } = await invokeChunkRoute({
        body: mixedBody,
        headers: mobileRequestHeaders(),
        resolvedClientOrigin: MOBILE_APP_ORIGIN,
      });

      expect(getStatus(res)).toBe(400);
      expect(lastRejection()["error"]).toBe("recorder-kind-mismatch");
      expect(gateMock).not.toHaveBeenCalled();
      expect(addJobMock).not.toHaveBeenCalled();
    });

    test("web application gate behavior still uses the raw browser Origin", async () => {
      const { res } = await invokeChunkRoute({ body: buildBody() });

      expect(getStatus(res)).toBe(202);
      expect((gateMock.mock.calls[0]![0] as JSONObject)["origin"]).toBe(
        "https://shop.example.com",
      );
    });
  });

  test("rejects an unsupported wire version with a stop", async () => {
    const { res } = await invokeChunkRoute({
      body: buildBody({ v: SESSION_REPLAY_WIRE_VERSION + 1 }),
    });

    expect(getStatus(res)).toBe(400);
    expect(lastRejection()["error"]).toBe("unsupported-wire-version");
    expect(lastRejection()["directive"]).toBe("stop");
  });

  test("a parsed (non-Buffer) body is refused rather than silently accepted", async () => {
    /*
     * This is what an accidental StartServer bypass regression looks like
     * from in here: the global JSON parser turns a binary body into {}.
     */
    const { res } = await invokeChunkRoute({ body: {} });

    expect(getStatus(res)).toBe(400);
    expect(addJobMock).not.toHaveBeenCalled();
  });

  test("an oversized indivisible snapshot answers 422, not 413", async () => {
    const envelope: SessionReplayChunkEnvelope = buildEnvelope({
      payloadBytes: MAX_SESSION_REPLAY_CHUNK_BYTES + 1,
    });

    const body: Buffer = Buffer.from(`${JSON.stringify(envelope)}\n`);

    const { res } = await invokeChunkRoute({ body });

    /*
     * 422 keeps the session alive with a fidelity notice instead of making
     * the whole recording vanish behind a size error. It is PER CHUNK, so
     * unlike the deterministic 400s it carries no stop.
     */
    expect(getStatus(res)).toBe(422);
    const payload: JSONObject = sendJsonMock.mock
      .calls[0]![2] as unknown as JSONObject;
    expect(payload["directive"]).toBeUndefined();
  });

  /*
   * #12594: a chunk placed past where any session reaches (an offset past
   * MAX_SESSION_REPLAY_CHUNK_OFFSET_MS) is refused on its own. The frames
   * beside it are staged byte for byte and the request answered 202, the
   * refused one counted once the request is taken; a request of nothing
   * else is a per-chunk 422, which the recorder drops and carries on from.
   */
  describe("a chunk past where any session reaches", () => {
    const OUT_OF_BOUNDS: string = "chunk-offset-out-of-bounds";

    function concat(frames: Array<Buffer>): Buffer {
      return Buffer.concat(
        frames.map((frame: Buffer): Uint8Array => {
          return new Uint8Array(frame);
        }),
      );
    }

    test("the frames beside it are staged byte for byte, the request answered 202, and it is counted", async () => {
      const first: Buffer = buildBody({ chunkIndex: 0 });
      const refused: Buffer = buildBody({
        chunkIndex: 1,
        chunkEndOffsetMs: 2 ** 31,
      });
      const third: Buffer = buildBody({
        chunkIndex: 2,
        chunkStartOffsetMs: 30_000,
        chunkEndOffsetMs: 45_000,
      });

      const { res } = await invokeChunkRoute({
        body: concat([first, refused, third]),
      });

      expect(getStatus(res)).toBe(202);

      const staged: Buffer = (addJobMock.mock.calls[0]![0] as JSONObject)[
        "body"
      ] as Buffer;

      expect(staged.toString("base64")).toBe(
        concat([first, third]).toString("base64"),
      );

      // What the worker will read back: the two kept frames, nothing refused.
      const reparsed: SessionReplayParseResult =
        SessionReplayEnvelopeParser.parse(staged, APP_IDENTIFIER);

      expect(reparsed.isValid).toBe(true);

      if (!reparsed.isValid) {
        throw new Error(`Unexpected parse failure: ${reparsed.error}`);
      }

      expect(
        reparsed.frames.map((frame: ParsedSessionReplayFrame): number => {
          return frame.envelope.chunkIndex;
        }),
      ).toEqual([0, 2]);
      expect(reparsed.refusedFrames).toEqual([]);

      // The gate judged, and budgets were charged for, what is staged.
      const gateInput: JSONObject = gateMock.mock.calls[0]![0] as JSONObject;
      expect(gateInput["chunkCount"]).toBe(2);
      expect(gateInput["maxChunkIndex"]).toBe(2);
      expect(gateInput["payloadBytes"]).toBe(first.length + third.length);

      expect(recordRefusedFramesMock).toHaveBeenCalledTimes(1);
      expect(recordRefusedFramesMock).toHaveBeenCalledWith(
        [
          {
            reason: OUT_OF_BOUNDS,
            sessionId: "a".repeat(32),
            tabId: "b".repeat(16),
            chunkIndex: 1,
          },
        ],
        { projectId: PROJECT_ID, appIdentifier: APP_IDENTIFIER },
      );

      // Counted only once the chunks it rode with were staged.
      expect(
        recordRefusedFramesMock.mock.invocationCallOrder[0]!,
      ).toBeGreaterThan(addJobMock.mock.invocationCallOrder[0]!);
    });

    test("a request of nothing else is a per-chunk 422, with no stop, and nothing staged or counted", async () => {
      const { res } = await invokeChunkRoute({
        body: concat([
          buildBody({ chunkIndex: 0, chunkStartOffsetMs: 7_430_000_000_000 }),
          buildBody({ chunkIndex: 1, chunkEndOffsetMs: 1e21 }),
        ]),
      });

      expect(getStatus(res)).toBe(422);

      const payload: JSONObject = sendJsonMock.mock
        .calls[0]![2] as unknown as JSONObject;
      expect(payload["error"]).toBe(OUT_OF_BOUNDS);
      // Per chunk: the recorder drops it and goes on recording.
      expect(payload["directive"]).toBeUndefined();
      expect(res.locals["replayGateReason"]).toBe(OUT_OF_BOUNDS);

      expect(gateMock).not.toHaveBeenCalled();
      expect(addJobMock).not.toHaveBeenCalled();
      expect(recordRefusedFramesMock).not.toHaveBeenCalled();
    });

    test("nothing is counted for a request the gate turns away", async () => {
      gateMock.mockResolvedValue({
        outcome: SessionReplayGateOutcome.Stop,
        directive: "stop",
        configEpoch: 7,
        reason: "not-enabled",
      } as never);

      const { res } = await invokeChunkRoute({
        body: concat([
          buildBody({ chunkIndex: 0 }),
          buildBody({ chunkIndex: 1, chunkEndOffsetMs: 2 ** 31 }),
        ]),
      });

      expect(res.statusCode).toBe(204);
      expect(addJobMock).not.toHaveBeenCalled();
      expect(recordRefusedFramesMock).not.toHaveBeenCalled();
    });

    test("nothing is counted when the chunks beside it could not be staged", async () => {
      addJobMock.mockRejectedValue(new Error("redis down") as never);

      const { res } = await invokeChunkRoute({
        body: concat([
          buildBody({ chunkIndex: 0 }),
          buildBody({ chunkIndex: 1, chunkEndOffsetMs: 2 ** 31 }),
        ]),
      });

      expect(getStatus(res)).toBe(503);
      expect(recordRefusedFramesMock).not.toHaveBeenCalled();
    });

    test("a request with nothing refused is staged as the very body that arrived", async () => {
      const body: Buffer = concat([
        buildBody({ chunkIndex: 0 }),
        buildBody({ chunkIndex: 1, chunkEndOffsetMs: 3 * 60 * 60 * 1000 }),
      ]);

      await invokeChunkRoute({ body });

      expect((addJobMock.mock.calls[0]![0] as JSONObject)["body"]).toBe(body);

      // Nothing to count: any call made carries no refused frame.
      for (const call of recordRefusedFramesMock.mock.calls) {
        expect(call[0]).toEqual([]);
      }
    });
  });

  test("stages the raw request body, unchanged", async () => {
    const body: Buffer = buildBody();

    await invokeChunkRoute({ body });

    const args: JSONObject = addJobMock.mock.calls[0]![0] as JSONObject;

    expect(args["projectId"]).toBe(PROJECT_ID);
    expect(args["appIdentifier"]).toBe(APP_IDENTIFIER);
    expect((args["body"] as Buffer).toString("base64")).toBe(
      body.toString("base64"),
    );
    expect(args["serverReceiveUnixMs"]).toBeGreaterThan(0);
  });

  /*
   * Geo headers are client-controlled unless the ingress overwrites them, and
   * nothing in the Nginx config strips cf-ipcountry / x-vercel-ip-country.
   * SESSION_REPLAY_TRUSTED_GEO_HEADER is unset in this test environment, so
   * nothing may be believed.
   */
  test("a client-supplied country header is not believed by default", async () => {
    await invokeChunkRoute({
      body: buildBody(),
      headers: {
        "cf-ipcountry": "KP",
        "x-vercel-ip-country": "KP",
        "x-country-code": "KP",
      },
    });

    const args: JSONObject = addJobMock.mock.calls[0]![0] as JSONObject;

    expect(args["countryCode"]).toBe("");
  });
});

/*
 * A customer's web application firewall refused every chunk: the OWASP
 * Core Rule Set allows only a few request content types (920420), and the
 * vendor type chunks used to carry is not one of them. Recorders now send
 * application/octet-stream and write each envelope line with its `%`, `&`
 * and `http/` escaped and a space before the newline. The route never
 * branched on Content-Type - the body reader is chosen by path - and these
 * tests keep it that way, for the new recorders and for every pinned
 * browser artifact and shipped mobile build that still sends the old type.
 */
describe("POST /session-replay/v1/chunk from behind a web application firewall", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    addJobMock.mockResolvedValue(undefined as never);
    markChunkReceivedMock.mockResolvedValue(undefined as never);
    markBudgetExceededMock.mockResolvedValue(undefined as never);
    updateLastSeenMock.mockResolvedValue(undefined as never);
    gateMock.mockResolvedValue({
      outcome: SessionReplayGateOutcome.Accepted,
      directive: "continue",
      configEpoch: 99,
      reason: "accepted",
      policy: { samplePercentage: 100, rumApplicationId: RUM_APPLICATION_ID },
    } as never);
  });

  /* A body exactly as a current recorder writes it. */
  function buildEncodedBody(
    overrides?: Partial<SessionReplayChunkEnvelope>,
  ): Buffer {
    const payload: Buffer = zlib.gzipSync(
      new Uint8Array(
        Buffer.from(
          SessionReplayWireEncoding.escapeJson(
            JSON.stringify([{ type: 2, data: { text: "50% & HTTP/1.1" } }]),
          ),
        ),
      ),
    );

    const envelope: SessionReplayChunkEnvelope = buildEnvelope({
      url: "https://shop.example.com/search/gadget+case%20x",
      ...overrides,
      payloadBytes: payload.length,
    });

    return Buffer.concat([
      new Uint8Array(
        Buffer.from(SessionReplayWireEncoding.encodeEnvelopeLine(envelope)),
      ),
      new Uint8Array(payload),
    ]);
  }

  /* Run the real body reader, then the route, as Express would. */
  async function postThroughBodyReader(
    body: Buffer,
    contentType: string | undefined,
  ): Promise<FakeResponse> {
    const headers: Record<string, string> = {
      [SESSION_REPLAY_APP_IDENTIFIER_HEADER]: APP_IDENTIFIER,
      origin: "https://shop.example.com",
      "content-length": String(body.length),
    };

    if (contentType !== undefined) {
      headers["content-type"] = contentType;
    }

    const stream: EventEmitter & Record<string, unknown> =
      new EventEmitter() as EventEmitter & Record<string, unknown>;

    stream["headers"] = headers;
    stream["resume"] = (): void => {
      // Nothing to drain in a test.
    };

    let continued: boolean = false;

    const reading: Promise<void> = SessionReplayRequestMiddleware.parseBody(
      stream as unknown as ExpressRequest,
      buildResponse() as unknown as ExpressResponse,
      ((): void => {
        continued = true;
      }) as NextFunction,
    );

    /* In two pieces, the way a socket delivers it. */
    stream.emit("data", body.subarray(0, 7));
    stream.emit("data", body.subarray(7));
    stream.emit("end");

    await reading;

    expect(continued).toBe(true);
    expect(Buffer.isBuffer(stream["body"])).toBe(true);

    const { res } = await invokeChunkRoute({
      body: stream["body"],
      headers: headers,
    });

    return res;
  }

  const contentTypes: Array<{ name: string; value: string | undefined }> = [
    {
      name: "application/octet-stream (current recorders)",
      value: SESSION_REPLAY_CONTENT_TYPE,
    },
    {
      name: "the legacy vendor type (pinned and shipped recorders)",
      value: SESSION_REPLAY_LEGACY_CONTENT_TYPE,
    },
    {
      name: "a Content-Type with parameters",
      value: "application/octet-stream; charset=binary",
    },
    { name: "no Content-Type at all", value: undefined },
  ];

  for (const contentType of contentTypes) {
    test(`accepts and stages an escaped chunk sent as ${contentType.name}`, async () => {
      const body: Buffer = buildEncodedBody();

      const res: FakeResponse = await postThroughBodyReader(
        body,
        contentType.value,
      );

      expect(getStatus(res)).toBe(202);
      expect(addJobMock).toHaveBeenCalledTimes(1);

      const args: JSONObject = addJobMock.mock.calls[0]![0] as JSONObject;

      expect((args["body"] as Buffer).toString("base64")).toBe(
        body.toString("base64"),
      );
    });
  }

  test("the current recorders' content type is octet-stream, and the old one still differs", () => {
    expect(SESSION_REPLAY_CONTENT_TYPE).toBe("application/octet-stream");
    expect(SESSION_REPLAY_LEGACY_CONTENT_TYPE).toBe(
      "application/vnd.oneuptime.session-replay.v1",
    );
  });

  test("an old recorder's plain frame is still accepted next to the new format", async () => {
    const res: FakeResponse = await postThroughBodyReader(
      buildBody(),
      SESSION_REPLAY_LEGACY_CONTENT_TYPE,
    );

    expect(getStatus(res)).toBe(202);
  });

  test("a parsed envelope keeps its url, not the escaped text", () => {
    const parsed: SessionReplayParseResult = SessionReplayEnvelopeParser.parse(
      buildEncodedBody(),
      APP_IDENTIFIER,
    );

    expect(parsed.isValid).toBe(true);

    if (parsed.isValid) {
      expect(parsed.frames[0]!.envelope.url).toBe(
        "https://shop.example.com/search/gadget+case%20x",
      );
    }
  });
});

describe("GET /session-replay/v1/config and /validate", () => {
  test("both routes are registered", () => {
    expect(registeredGetHandlers["/session-replay/v1/config"]).toBeDefined();
    expect(registeredGetHandlers["/session-replay/v1/validate"]).toBeDefined();
  });

  test("the config route is authenticated and the validate route is not", () => {
    /*
     * validate deliberately runs without the auth middleware: its entire
     * job is to answer "is this token accepted?", which a 401 from the auth
     * middleware could not express as a body.
     */
    expect(registeredGetHandlers["/session-replay/v1/config"]).toContain(
      authMiddleware,
    );
    expect(registeredGetHandlers["/session-replay/v1/validate"]).not.toContain(
      authMiddleware,
    );
  });
});

/*
 * The key probe answers for a Mobile key as the chunk route would (issue
 * #10540): a Mobile key records only the app it is pinned to, so a probe
 * that names another app is told the key will not do, with the guard's own
 * reason and sentence, and one that names its own app, or none, that it
 * will.
 */
describe("GET /session-replay/v1/validate with a Mobile key", () => {
  const MOBILE_APP: string = "storefront-mobile";

  function keyPolicy(
    keyType: TelemetryIngestionKeyType,
    pinnedServiceName: string | null,
  ): TelemetryIngestionKeyPolicy {
    return {
      ingestionKeyId: ObjectID.generate(),
      projectId: PROJECT_ID,
      keyType: keyType,
      allowedOrigins:
        keyType === TelemetryIngestionKeyType.Browser
          ? ["app://com.example.storefront"]
          : [],
      pinnedServiceName: pinnedServiceName,
      isEnabled: true,
      expiresAt: null,
      requestsPerMinuteLimit: null,
    };
  }

  async function probe(data: {
    policy: TelemetryIngestionKeyPolicy;
    appIdentifier?: string;
  }): Promise<{ body: JSONObject; statusCode: number | undefined }> {
    (
      TelemetryIngestionKeyService.getPolicyFromSecretKey as unknown as MockedFn
    ).mockResolvedValue(data.policy as never);

    const handlers: Array<unknown> =
      registeredGetHandlers["/session-replay/v1/validate"]!;
    const handler: (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void> = handlers[handlers.length - 1] as (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void>;

    const headers: Record<string, string> = {
      "x-oneuptime-token": "mobile-key-token",
    };

    if (data.appIdentifier !== undefined) {
      headers[SESSION_REPLAY_APP_IDENTIFIER_HEADER] = data.appIdentifier;
    }

    await handler(
      { headers } as unknown as ExpressRequest,
      buildResponse() as unknown as ExpressResponse,
      jest.fn() as unknown as NextFunction,
    );

    expect(sendJsonMock).toHaveBeenCalledTimes(1);

    const call: Array<unknown> = sendJsonMock.mock.calls[0] as Array<unknown>;

    return {
      body: call[2] as JSONObject,
      statusCode: (
        call[3] as { statusCode?: StatusCode } | undefined
      )?.statusCode?.toNumber(),
    };
  }

  beforeEach(() => {
    jest.clearAllMocks();
  });

  test("a Mobile key naming the app it is pinned to is valid for replay", async () => {
    const answer: { body: JSONObject; statusCode: number | undefined } =
      await probe({
        policy: keyPolicy(TelemetryIngestionKeyType.Mobile, MOBILE_APP),
        appIdentifier: ` ${MOBILE_APP.toUpperCase()} `,
      });

    expect(answer.statusCode).toBeUndefined();
    expect(answer.body["valid"]).toBe(true);
    expect(answer.body["keyType"]).toBe(TelemetryIngestionKeyType.Mobile);
  });

  test("a Mobile key naming another app is not, as the chunk route would refuse it", async () => {
    const answer: { body: JSONObject; statusCode: number | undefined } =
      await probe({
        policy: keyPolicy(TelemetryIngestionKeyType.Mobile, MOBILE_APP),
        appIdentifier: APP_IDENTIFIER,
      });

    expect(answer.statusCode).toBe(401);
    expect(answer.body).toEqual({
      tokenProvided: true,
      valid: false,
      keyType: TelemetryIngestionKeyType.Mobile,
      reason: TelemetryIngestionKeyRefusalReason.SurfaceNotAllowedForMobileKey,
      message: MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
    });
    // Its pinned app stays the project's.
    expect(JSON.stringify(answer.body)).not.toContain(MOBILE_APP);
  });

  test("a Mobile key with no app named is valid: there is nothing to compare", async () => {
    const answer: { body: JSONObject; statusCode: number | undefined } =
      await probe({
        policy: keyPolicy(TelemetryIngestionKeyType.Mobile, MOBILE_APP),
      });

    expect(answer.body["valid"]).toBe(true);
    expect(answer.body["appIdentifierProvided"]).toBe(false);
  });

  test("a Browser key is valid for any app it names, as before", async () => {
    const answer: { body: JSONObject; statusCode: number | undefined } =
      await probe({
        policy: keyPolicy(TelemetryIngestionKeyType.Browser, null),
        appIdentifier: APP_IDENTIFIER,
      });

    expect(answer.body["valid"]).toBe(true);
    expect(answer.body["keyType"]).toBe(TelemetryIngestionKeyType.Browser);
  });
});

describe("recorder artifact delivery", () => {
  /*
   * Regression guard for a shipped-but-unreachable feature: the build
   * produced public/dist/{recorder.js,loader.js} and the config endpoint
   * advertised a version, but NOTHING in the repo served the files, so no
   * browser could ever load the recorder. Nothing else in the test suite
   * would have noticed - every unit test passed.
   */
  test("both artifact routes are registered", () => {
    expect(
      registeredGetHandlers["/session-replay/v1/recorder.js"],
    ).toBeDefined();
    expect(
      registeredGetHandlers["/session-replay/latest/recorder.js"],
    ).toBeDefined();
  });

  test("artifact routes are public, because a customer page loads them with a plain script tag", () => {
    /*
     * These carry no secrets and no project data. Requiring the ingestion
     * key here would mean putting it in a URL on a third-party page, which
     * is strictly worse than serving a public static script.
     */
    expect(
      registeredGetHandlers["/session-replay/v1/recorder.js"],
    ).not.toContain(authMiddleware);
    expect(
      registeredGetHandlers["/session-replay/latest/recorder.js"],
    ).not.toContain(authMiddleware);
  });

  test("the loader route is declared WITHOUT the /telemetry prefix", () => {
    /*
     * The router is mounted at both "/" and "/telemetry", so declaring
     * "/telemetry/session-replay/..." here would actually serve
     * "/telemetry/telemetry/session-replay/...". The public URL customers
     * paste is /telemetry/session-replay/v1/recorder.js, and it is the
     * mount that supplies that prefix.
     */
    for (const path of Object.keys(registeredGetHandlers)) {
      expect(path.startsWith("/telemetry/")).toBe(false);
    }
  });

  test("latest serves the current artifact with no-store and CORS", async () => {
    const handlers: Array<unknown> | undefined =
      registeredGetHandlers["/session-replay/latest/recorder.js"];

    const handler: (
      req: ExpressRequest,
      res: ExpressResponse,
    ) => void | Promise<void> = handlers![handlers!.length - 1] as (
      req: ExpressRequest,
      res: ExpressResponse,
    ) => void | Promise<void>;

    const latestPathSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(BrowserRecorderManifest, "getLatestRecorderPath")
      .mockReturnValue("/tmp/recorder.js");
    const res: FakeResponse = buildResponse();

    await handler(
      { params: {}, headers: {} } as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
    );

    expect(res.sentFilePath).toBe("/tmp/recorder.js");
    expect(res.headers["Cache-Control"]).toBe("no-store");
    expect(res.headers["Access-Control-Allow-Origin"]).toBe("*");
    expect(res.headers["X-Content-Type-Options"]).toBe("nosniff");

    latestPathSpy.mockRestore();
  });

  test("latest 404 is no-store so a missing build cannot poison the stable URL", async () => {
    const handlers: Array<unknown> | undefined =
      registeredGetHandlers["/session-replay/latest/recorder.js"];

    const handler: (
      req: ExpressRequest,
      res: ExpressResponse,
    ) => void | Promise<void> = handlers![handlers!.length - 1] as (
      req: ExpressRequest,
      res: ExpressResponse,
    ) => void | Promise<void>;

    const latestPathSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(BrowserRecorderManifest, "getLatestRecorderPath")
      .mockReturnValue(null);
    const res: FakeResponse = buildResponse();

    await handler(
      { params: {}, headers: {} } as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
    );

    expect(res.statusCode).toBe(404);
    expect(res.sentFilePath).toBeNull();
    expect(res.headers["Cache-Control"]).toBe("no-store");

    latestPathSpy.mockRestore();
  });
});

/*
 * THE RECORDER GOES AS THE IMAGE COMPRESSED IT (#12519): the image writes
 * each artifact's brotli and gzip beside it (Common/UI/esbuild-precompress.js
 * --write), and a browser on a customer's site that takes one is sent it,
 * with every header the artifact has always had.
 */
describe("recorder artifact delivery, compressed once", () => {
  interface EsbuildPrecompressModule {
    precompressFile: (filePath: string) => Promise<unknown>;
  }

  interface EncodedResponse extends FakeResponse {
    sentRoot: string | null;
    vary: (field: string) => void;
    type: (extension: string) => void;
    removeHeader: (name: string) => void;
  }

  const buildEncodedResponse: () => EncodedResponse = (): EncodedResponse => {
    const res: EncodedResponse = {
      ...buildResponse(),
      sentRoot: null,
      vary: (field: string): void => {
        res.headers["Vary"] = field;
      },
      type: (extension: string): void => {
        res.headers["Content-Type"] = `type of ${extension}`;
      },
      removeHeader: (name: string): void => {
        delete res.headers[name];
      },
    } as EncodedResponse;

    res.setHeader = (name: string, value: string): void => {
      res.headers[name] = value;
    };
    res.sendFile = ((
      filePath: string,
      options: { root?: string } | ((error?: Error) => void),
      callback?: (error?: Error) => void,
    ): void => {
      res.sentFilePath = filePath;
      res.sentRoot = typeof options === "object" ? options.root || null : null;
      res.headersSent = true;
      (typeof options === "function" ? options : callback)?.();
    }) as FakeResponse["sendFile"];

    return res;
  };

  const latestHandler: () => (
    req: ExpressRequest,
    res: ExpressResponse,
  ) => void | Promise<void> = (): ((
    req: ExpressRequest,
    res: ExpressResponse,
  ) => void | Promise<void>) => {
    const handlers: Array<unknown> | undefined =
      registeredGetHandlers["/session-replay/latest/recorder.js"];

    return handlers![handlers!.length - 1] as (
      req: ExpressRequest,
      res: ExpressResponse,
    ) => void | Promise<void>;
  };

  let directory: string = "";
  let recorderPath: string = "";

  beforeEach(async () => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-recorder-"));
    recorderPath = path.join(directory, "recorder.js");
    fs.writeFileSync(
      recorderPath,
      `(function(){${'var a="rrweb-recorder";'.repeat(400)}})();\n`,
    );

    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    const precompress: EsbuildPrecompressModule = require(
      path.resolve(__dirname, "../../../Common/UI/esbuild-precompress.js"),
    ) as EsbuildPrecompressModule;

    await precompress.precompressFile(recorderPath);
  });

  test("latest goes to a browser that takes brotli as its .br, with the artifact's own headers", async () => {
    const latestPathSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(BrowserRecorderManifest, "getLatestRecorderPath")
      .mockReturnValue(recorderPath);
    const res: EncodedResponse = buildEncodedResponse();

    await latestHandler()(
      {
        params: {},
        headers: { "accept-encoding": "gzip, deflate, br" },
      } as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
    );

    expect([res.sentRoot, res.sentFilePath]).toEqual([
      directory,
      "recorder.js.br",
    ]);
    expect(res.headers["Content-Encoding"]).toBe("br");
    expect(res.headers["Content-Type"]).toBe(
      BrowserRecorderManifest.ARTIFACT_CONTENT_TYPE,
    );
    expect(res.headers["Cache-Control"]).toBe("no-store");
    expect(res.headers["Access-Control-Allow-Origin"]).toBe("*");
    expect(res.headers["X-Content-Type-Options"]).toBe("nosniff");
    expect(res.headers["Vary"]).toBe("Accept-Encoding");

    latestPathSpy.mockRestore();
    fs.rmSync(directory, { recursive: true, force: true });
  });

  test("latest goes as it is, with the same headers, to a client that takes neither", async () => {
    const latestPathSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(BrowserRecorderManifest, "getLatestRecorderPath")
      .mockReturnValue(recorderPath);
    const res: EncodedResponse = buildEncodedResponse();

    await latestHandler()(
      { params: {}, headers: {} } as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
    );

    expect(res.sentFilePath).toBe(recorderPath);
    expect(res.headers["Content-Encoding"]).toBeUndefined();
    expect(res.headers["Content-Type"]).toBe(
      BrowserRecorderManifest.ARTIFACT_CONTENT_TYPE,
    );
    expect(res.headers["Cache-Control"]).toBe("no-store");
    expect(res.headers["Access-Control-Allow-Origin"]).toBe("*");

    latestPathSpy.mockRestore();
    fs.rmSync(directory, { recursive: true, force: true });
  });
});

describe("SessionReplayRequestMiddleware.parseBody", () => {
  interface FakeRequest extends EventEmitter {
    body?: unknown;
    headers: Record<string, string>;
    destroy: () => void;
    resume: () => void;
    destroyed: boolean;
    resumed: boolean;
  }

  function buildRequest(headers?: Record<string, string>): FakeRequest {
    const req: FakeRequest = new EventEmitter() as FakeRequest;

    req.headers = headers || {};
    req.destroyed = false;
    req.resumed = false;
    req.destroy = (): void => {
      req.destroyed = true;
    };
    req.resume = (): void => {
      req.resumed = true;
    };

    return req;
  }

  test("reads a well-sized body into a Buffer and continues", async () => {
    const req: FakeRequest = buildRequest();
    const res: FakeResponse = buildResponse();

    let called: boolean = false;

    const promise: Promise<void> = SessionReplayRequestMiddleware.parseBody(
      req as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
      ((): void => {
        called = true;
      }) as NextFunction,
    );

    req.emit("data", Buffer.from("hello"));
    req.emit("end");

    await promise;

    expect(called).toBe(true);
    expect(Buffer.isBuffer(req.body)).toBe(true);
    expect((req.body as Buffer).toString()).toBe("hello");
  });

  test("rejects an over-cap Content-Length before reading a byte", async () => {
    const req: FakeRequest = buildRequest({
      "content-length": String(MAX_SESSION_REPLAY_CHUNK_BYTES + 1),
    });
    const res: FakeResponse = buildResponse();

    let called: boolean = false;

    await SessionReplayRequestMiddleware.parseBody(
      req as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
      ((): void => {
        called = true;
      }) as NextFunction,
    );

    expect(res.statusCode).toBe(413);
    expect(called).toBe(false);
  });

  test("sends 413 BEFORE it stops consuming, and never destroys the socket", async () => {
    const req: FakeRequest = buildRequest();
    const res: FakeResponse = buildResponse();

    let called: boolean = false;

    const promise: Promise<void> = SessionReplayRequestMiddleware.parseBody(
      req as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
      ((): void => {
        called = true;
      }) as NextFunction,
    );

    /* Two chunks that together exceed the cap. */
    const half: Buffer = Buffer.alloc(
      Math.ceil(MAX_SESSION_REPLAY_CHUNK_BYTES / 2) + 1,
    );

    req.emit("data", half);
    req.emit("data", half);

    await promise;

    expect(res.statusCode).toBe(413);
    /*
     * req.destroy() would tear down the socket, so the recorder would see a
     * network error instead of a status code - and it classifies network
     * errors as retryable, so it would retry the same oversized chunk
     * forever while never learning what was wrong.
     */
    expect(req.destroyed).toBe(false);
    /* The remainder is drained so the keep-alive connection stays usable. */
    expect(req.resumed).toBe(true);
    expect(called).toBe(false);
  });

  test("an already-parsed body short-circuits rather than double-reading", async () => {
    const req: FakeRequest = buildRequest();
    req.body = { alreadyParsed: true };

    const res: FakeResponse = buildResponse();

    let called: boolean = false;

    await SessionReplayRequestMiddleware.parseBody(
      req as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
      ((): void => {
        called = true;
      }) as NextFunction,
    );

    expect(called).toBe(true);
    expect(res.statusCode).toBe(0);
  });
});

/*
 * Source-level assertions on StartServer's body-parser bypass.
 *
 * A jest test cannot exercise the real Express stack here, and the failure
 * this guards against is silent: if the predicate were `startsWith`, the
 * /telemetry-prefixed path would fall into the global gzip fast-path, which
 * has no size limit and hands the router an already-decompressed body -
 * defeating the byte cap entirely, with no visible symptom.
 */
describe("StartServer body-parser bypass covers session replay", () => {
  const startServerSource: string = fs.readFileSync(
    path.join(__dirname, "../../../Common/Server/Utils/StartServer.ts"),
    "utf-8",
  );

  /*
   * Which paths the body parsers leave unread is IngestRequestPath's to say
   * (isIngestRequestPath, since #12167): StartServer asks it once a request,
   * and the tracing that samples the ingest routes asks it too.
   */
  const ingestRequestPathSource: string = fs.readFileSync(
    path.join(__dirname, "../../../Common/Server/Utils/IngestRequestPath.ts"),
    "utf-8",
  );

  test("the ingest paths name session replay with .includes, so every prefix the router is mounted on is one", () => {
    expect(ingestRequestPathSource).toContain(
      'path.includes("/session-replay/v1/")',
    );
  });

  test("the JSON parser is bypassed on isIngestRequestPath, which sets the bypass flag, and the urlencoded parser reuses that flag", () => {
    // The JSON parser's middleware: the one place StartServer asks.
    expect(
      startServerSource.match(/isIngestRequestPath\(req\.path\)/g),
    ).toEqual(["isIngestRequestPath(req.path)"]);
    expect(startServerSource).toMatch(
      /if \(isIngestRequestPath\(req\.path\)\) \{\s*\(req as unknown as Record<symbol, boolean>\)\[BODY_PARSER_BYPASSED\] = true;\s*return next\(\);/,
    );

    // The urlencoded parser's middleware: the flag, not the path again.
    expect(startServerSource).toMatch(
      /if \(\(req as unknown as Record<symbol, boolean>\)\[BODY_PARSER_BYPASSED\]\) \{\s*next\(\);\s*\} else \{\s*(\/\/[^\n]*\s*)?AppBodyParsers\.readForm\(/,
    );
  });

  test("the session-replay bypass is never written as startsWith", () => {
    for (const source of [startServerSource, ingestRequestPathSource]) {
      expect(source).not.toMatch(/\.startsWith\(\s*["'`]\/session-replay/);
    }
  });

  test("the app-identifier header is listed on Access-Control-Allow-Headers", () => {
    /*
     * A source assertion only because setDefaultHeaders writes this one on
     * simple responses. The values that govern the PREFLIGHT (Max-Age) and
     * cross-origin readability (Expose-Headers) are asserted for real, by
     * driving the cors middleware, in
     * Common/Tests/Server/Utils/CorsOptions.test.ts - @types/cors is not
     * resolvable from App. This one is pinned to the header LINE rather than
     * the whole file, so the explanatory comment above it cannot satisfy it
     * on its own the way the previous version of this test could.
     */
    const allowHeadersLine: string =
      startServerSource.split("\n").find((line: string): boolean => {
        return line.includes("X-Requested-With, X-HTTP-Method-Override");
      }) || "";

    expect(allowHeadersLine).toContain("x-oneuptime-token");
    expect(allowHeadersLine).toContain(SESSION_REPLAY_APP_IDENTIFIER_HEADER);
  });
});

/*
 * The replay router is mounted on TELEMETRY_PREFIXES, so
 * /telemetry/session-replay/v1/chunk is as live as /session-replay/v1/chunk -
 * that is the whole reason StartServer's bypass predicates use .includes.
 * nginx sets no global client_max_body_size, so a location without one gets
 * the 1M default and answers a bare 413 with no directive, giving the app no
 * chance to reply.
 */
describe("Nginx body size covers every path the replay router is mounted on", () => {
  const nginxSource: string = fs.readFileSync(
    path.join(__dirname, "../../../Nginx/default.conf.template"),
    "utf-8",
  );

  function locationBlock(name: string): string {
    const marker: string = `location ${name} {`;
    const start: number = nginxSource.indexOf(marker);

    if (start === -1) {
      return "";
    }

    const end: number = nginxSource.indexOf("\n    }", start);

    return nginxSource.substring(start, end === -1 ? undefined : end);
  }

  test("the /session-replay location raises the body limit", () => {
    expect(locationBlock("/session-replay")).toContain(
      "client_max_body_size 4M;",
    );
  });

  test("the /telemetry location raises it too", () => {
    expect(locationBlock("/telemetry")).toContain("client_max_body_size 4M;");
  });
});
