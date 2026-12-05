import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  SessionReplayFrustrationSignalsConfig,
  getDefaultSessionReplayFrustrationSettings,
  toSessionReplayFrustrationSignalsConfig,
} from "Common/Types/Rum/SessionReplayFrustrationSignals";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import {
  SESSION_REPLAY_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_RECORDER_KIND_HEADER,
  SESSION_REPLAY_USER_REF_HEADER,
} from "Common/Types/Rum/SessionReplay";
import SessionReplayCaptureTrigger from "Common/Types/Rum/SessionReplayCaptureTrigger";
import SessionReplayConsentMode from "Common/Types/Rum/SessionReplayConsentMode";
import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";

/*
 * GET /session-replay/v1/config - the Wave 4 surface: the response must
 * carry the correlation/performance policy verbatim, and the targeted-
 * capture handshake must consume its one-shot Redis key with the right
 * cache semantics. The route module is imported against a mocked router,
 * exactly like SessionReplayIngestAPI.test.ts.
 */

const registeredGetHandlers: Record<string, Array<unknown>> = {};

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return {
          post: (): void => {
            // Chunk-path registration is irrelevant to this suite.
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

jest.mock("Common/Server/Middleware/TelemetryIngest", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
      forSurface: jest.fn(() => {
        return jest.fn();
      }),
    },
  };
});

jest.mock("Common/Server/Middleware/TelemetryIngestionDisabled", () => {
  return {
    __esModule: true,
    default: {
      middleware: jest.fn(),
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
      /*
       * The real If-None-Match comparison: the revalidation cases below are
       * about what a browser's conditional request gets, not a stand-in's.
       */
      isETagMatched: (req: unknown, etag: string): boolean => {
        interface ResponseModule {
          default: { isETagMatched: (req: unknown, etag: string) => boolean };
        }

        const actual: ResponseModule = jest.requireActual(
          "Common/Server/Utils/Response",
        ) as ResponseModule;

        return actual.default.isETagMatched(req, etag);
      },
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

/*
 * resolvePolicy is derived from getPolicy so the cases below can keep
 * seeding one mock; a null policy resolves as "application-not-enabled"
 * unless a test overrides resolvePolicy itself.
 */
jest.mock("Common/Server/Utils/SessionReplay/SessionReplayGateCache", () => {
  const getPolicy: ReturnType<typeof jest.fn> = jest.fn();

  return {
    __esModule: true,
    default: {
      getPolicy: getPolicy,
      resolvePolicy: jest.fn(async (data: unknown): Promise<unknown> => {
        const policy: unknown = await getPolicy(data);

        return {
          policy: policy,
          refusal: policy ? null : "application-not-enabled",
        };
      }),
      isOriginAllowed: jest.fn().mockReturnValue(true),
    },
    SessionReplayPolicyRefusal: {
      ProjectNotAllowed: "project-not-allowed",
      ApplicationNotEnabled: "application-not-enabled",
      ApplicationUnknown: "application-unknown",
      ProjectKilled: "project-killed",
      IdentifierMissing: "app-identifier-missing",
    },
  };
});

/*
 * The byte counters the config endpoint now consults before saying
 * "enabled" (audit finding ingest-10). Default: nothing used.
 */
jest.mock("Common/Server/Utils/SessionReplay/SessionReplayUsage", () => {
  return {
    __esModule: true,
    default: {
      getProjectBytesUsedToday: jest.fn(),
      getApplicationBytesUsedThisMonth: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/SessionReplay/SessionReplayTargeting", () => {
  return {
    __esModule: true,
    default: {
      consumeTarget: jest.fn(),
      isUsableUserRef: (userRef: unknown): boolean => {
        return (
          typeof userRef === "string" &&
          userRef.trim().length > 0 &&
          userRef.length <= 512
        );
      },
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
        isUnprocessableParseError: (): boolean => {
          return false;
        },
      },
      SessionReplayGateOutcome: {
        Accepted: "accepted",
        Stop: "stop",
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

jest.mock("../../FeatureSet/Telemetry/Config", () => {
  return {
    __esModule: true,
    SESSION_REPLAY_ENABLED_BY_DEFAULT: true,
    SESSION_REPLAY_INGEST_ENABLED: true,
    SESSION_REPLAY_TRUSTED_GEO_HEADER: "",
    SESSION_REPLAY_DEBUG: false,
    SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: 1024 * 1024 * 1024,
  };
});

/*
 * A published latest artifact, so the endpoint takes the LIVE path instead
 * of reporting itself disabled for want of a build.
 */
jest.mock("../../FeatureSet/BrowserRecorder/Manifest", () => {
  return {
    __esModule: true,
    ARTIFACT_CONTENT_TYPE: "application/javascript",
    IMMUTABLE_RECORDER_CACHE_CONTROL: "public, max-age=31536000, immutable",
    LOADER_CACHE_CONTROL: "public, max-age=300",
    RECORDER_CACHE_CONTROL: "no-store",
    getArtifactFilePath: jest.fn(),
    getImmutableRecorderPath: jest.fn(),
    getLatestRecorderPath: jest.fn(),
    getRecorderContentHash: jest.fn((): string | null => {
      return null;
    }),
    getRecorderVersion: jest.fn((): string | null => {
      return "latest";
    }),
    getRecorderIntegrity: jest.fn((): string | null => {
      return null;
    }),
  };
});

import Response from "Common/Server/Utils/Response";
import RumApplicationService from "Common/Server/Services/RumApplicationService";
import SessionReplayGateCache from "Common/Server/Utils/SessionReplay/SessionReplayGateCache";
import SessionReplayTargeting from "Common/Server/Utils/SessionReplay/SessionReplayTargeting";
import SessionReplayUsage from "Common/Server/Utils/SessionReplay/SessionReplayUsage";
import {
  getImmutableRecorderPath,
  getRecorderContentHash,
  getRecorderIntegrity,
  getRecorderVersion,
} from "../../FeatureSet/BrowserRecorder/Manifest";
// Importing the router module registers the routes on the mocked router.
import "../../FeatureSet/Telemetry/API/SessionReplayIngest";

type MockedFn = ReturnType<typeof jest.fn>;

const getPolicyMock: MockedFn =
  SessionReplayGateCache.getPolicy as unknown as MockedFn;
const resolvePolicyMock: MockedFn =
  SessionReplayGateCache.resolvePolicy as unknown as MockedFn;
const bytesUsedTodayMock: MockedFn =
  SessionReplayUsage.getProjectBytesUsedToday as unknown as MockedFn;
const bytesUsedThisMonthMock: MockedFn =
  SessionReplayUsage.getApplicationBytesUsedThisMonth as unknown as MockedFn;
const consumeTargetMock: MockedFn =
  SessionReplayTargeting.consumeTarget as unknown as MockedFn;
const sendJsonMock: MockedFn =
  Response.sendJsonObjectResponse as unknown as MockedFn;
const updateLastSeenMock: MockedFn =
  RumApplicationService.updateLastSeen as unknown as MockedFn;
const getRecorderVersionMock: MockedFn =
  getRecorderVersion as unknown as MockedFn;
const getRecorderIntegrityMock: MockedFn =
  getRecorderIntegrity as unknown as MockedFn;
const getRecorderContentHashMock: MockedFn =
  getRecorderContentHash as unknown as MockedFn;
const getImmutableRecorderPathMock: MockedFn =
  getImmutableRecorderPath as unknown as MockedFn;

const PROJECT_ID: ObjectID = ObjectID.generate();
const RUM_APPLICATION_ID: ObjectID = ObjectID.generate();
const APP_IDENTIFIER: string = "checkout-web";
const CONFIG_ROUTE: string = "/session-replay/v1/config";
const LATEST_RECORDER_VERSION: string = "latest";
const RECORDER_INTEGRITY: string = `sha384-${"A".repeat(64)}`;
const EXPECTED_CONFIG_VARY: string = [
  "Origin",
  "x-oneuptime-token",
  "x-oneuptime-service-token",
  "x-oneuptime-ingestion-key",
  SESSION_REPLAY_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_USER_REF_HEADER,
  SESSION_REPLAY_RECORDER_KIND_HEADER,
  SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER,
].join(", ");

/*
 * An application that changed every rule and named signals of its own: what
 * the gate hands the endpoint (SessionReplayGatePolicy.frustrationSignals).
 */
const CUSTOM_FRUSTRATION_SIGNALS: SessionReplayFrustrationSignalsConfig = {
  rageClick: {
    isEnabled: true,
    clickCount: 5,
    windowMs: 1500,
    radiusPx: 40,
    ignoreSelectors: [".quantity-stepper"],
  },
  deadClick: { isEnabled: false, timeoutMs: 3000, ignoreSelectors: [] },
  errorClick: { isEnabled: true, windowMs: 2000 },
  refreshRage: { isEnabled: true, reloadCount: 4, windowSeconds: 30 },
  customSignals: [
    {
      name: "Payment failed",
      trigger: "event",
      match: "payment_failed",
      isFrustration: true,
    },
    {
      name: "Help opened",
      trigger: "click",
      match: "#help",
      isFrustration: false,
    },
  ],
};

function buildPolicy(overrides?: Record<string, unknown>): unknown {
  return {
    projectId: PROJECT_ID,
    rumApplicationId: RUM_APPLICATION_ID,
    isProjectAllowed: true,
    isAppEnabled: true,
    allowedOrigins: ["https://shop.example.com"],
    maskingMode: SessionReplayMaskingMode.MaskAllText,
    consentMode: SessionReplayConsentMode.NotRequired,
    captureTrigger: SessionReplayCaptureTrigger.OnErrorOrFrustration,
    samplePercentage: 100,
    maskSelectors: [],
    blockSelectors: [],
    recordCanvas: false,
    captureUserIdentity: false,
    captureGeo: false,
    retentionInDays: 7,
    monthlyBudgetInGB: null,
    ignoreErrorPatterns: [],
    tracePropagationOrigins: ["https://api.example.com"],
    sameOriginTracePropagation: true,
    lcpBudgetMs: 4000,
    longTaskBudgetMs: 200,
    slowRequestBudgetMs: 5000,
    frustrationSignals: CUSTOM_FRUSTRATION_SIGNALS,
    isProductAnalyticsEnabled: false,
    productAnalyticsUserPropertyKeys: [],
    pageRules: { recordOnly: [], neverRecord: [] },
    readableEventPropertyKeys: [],
    configEpoch: 77,
    ...overrides,
  };
}

interface FakeResponse {
  headers: Record<string, string>;
  statusCode: number | undefined;
  ended: boolean;
  setHeader: (name: string, value: string) => void;
  status: (code: number) => FakeResponse;
  end: () => void;
}

function buildResponse(): FakeResponse {
  const res: FakeResponse = {
    headers: {},
    statusCode: undefined,
    ended: false,
    setHeader: (name: string, value: string): void => {
      res.headers[name] = value;
    },
    status: (code: number): FakeResponse => {
      res.statusCode = code;
      return res;
    },
    end: (): void => {
      res.ended = true;
    },
  };

  return res;
}

function buildRequest(headers?: Record<string, string>): unknown {
  return {
    projectId: PROJECT_ID,
    headers: {
      [SESSION_REPLAY_APP_IDENTIFIER_HEADER]: APP_IDENTIFIER,
      ...headers,
    },
  };
}

async function invokeConfigRoute(
  req: unknown,
  res: FakeResponse,
): Promise<void> {
  const handlers: Array<unknown> = registeredGetHandlers[CONFIG_ROUTE] || [];
  const terminal: unknown = handlers[handlers.length - 1];

  expect(typeof terminal).toBe("function");

  await (
    terminal as (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void>
  )(
    req as ExpressRequest,
    res as unknown as ExpressResponse,
    jest.fn() as unknown as NextFunction,
  );
}

async function callConfigRoute(
  req: unknown,
  res: FakeResponse,
): Promise<JSONObject> {
  await invokeConfigRoute(req, res);

  expect(sendJsonMock).toHaveBeenCalledTimes(1);

  return sendJsonMock.mock.calls[0]?.[2] as JSONObject;
}

describe("GET /session-replay/v1/config (wave 4 fields)", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    getRecorderVersionMock.mockImplementation((): string => {
      return LATEST_RECORDER_VERSION;
    });
    getRecorderIntegrityMock.mockImplementation((): null => {
      return null;
    });
    consumeTargetMock.mockResolvedValue(false as never);
    updateLastSeenMock.mockResolvedValue(undefined as never);
    bytesUsedTodayMock.mockResolvedValue(0 as never);
    bytesUsedThisMonthMock.mockResolvedValue(0 as never);
  });

  /*
   * REGRESSION: github.com/OneUptime/oneuptime/issues/3527.
   *
   * The config fetch is the ONLY request a healthy recorder makes under the
   * shipped default policy - capture trigger OnErrorOrFrustration, sample
   * percentage 0 - because nothing uploads until something goes wrong. So it
   * is the only honest liveness signal replay has, and without it an
   * application instrumented with the replay snippet alone sat on the
   * Dashboard as "Disconnected" with a Last Seen days old while its recorders
   * were fetching policy from this very route.
   */
  describe("RUM application liveness", () => {
    test("an enabled application is kept connected by the policy fetch alone", async () => {
      getPolicyMock.mockResolvedValue(buildPolicy() as never);

      await callConfigRoute(buildRequest(), buildResponse());

      expect(updateLastSeenMock).toHaveBeenCalledTimes(1);
      expect(updateLastSeenMock).toHaveBeenCalledWith(RUM_APPLICATION_ID);
    });

    /*
     * A sample percentage of 0 is the SHIPPED DEFAULT, and it is what the
     * reporter on #3527 was running. It must not make the application look
     * dead: the recorder is running, it is just not uploading yet.
     */
    test("a 0% sample percentage still counts as alive", async () => {
      getPolicyMock.mockResolvedValue(
        buildPolicy({ samplePercentage: 0 }) as never,
      );

      await callConfigRoute(buildRequest(), buildResponse());

      expect(updateLastSeenMock).toHaveBeenCalledWith(RUM_APPLICATION_ID);
    });

    /*
     * No policy means no application resolved at all, so there is nothing to
     * mark alive - and nothing to auto-create from an unauthenticated-shaped
     * identifier either.
     */
    test("a disabled or unknown application is not marked alive", async () => {
      getPolicyMock.mockResolvedValue(null as never);

      await callConfigRoute(buildRequest(), buildResponse());

      expect(updateLastSeenMock).not.toHaveBeenCalled();
    });

    test("a failed liveness write still returns a usable config", async () => {
      getPolicyMock.mockResolvedValue(buildPolicy() as never);
      updateLastSeenMock.mockRejectedValue(new Error("postgres down") as never);

      const body: JSONObject = await callConfigRoute(
        buildRequest(),
        buildResponse(),
      );

      expect(body["enabled"]).toBe(true);
    });
  });

  test("the live config mirrors the correlation and performance policy verbatim", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);

    const res: FakeResponse = buildResponse();
    const body: JSONObject = await callConfigRoute(buildRequest(), res);

    expect(body["enabled"]).toBe(true);
    expect(body["tracePropagationOrigins"]).toEqual([
      "https://api.example.com",
    ]);
    expect(body["sameOriginTracePropagation"]).toBe(true);
    expect(body["lcpBudgetMs"]).toBe(4000);
    expect(body["longTaskBudgetMs"]).toBe(200);
    expect(body["slowRequestBudgetMs"]).toBe(5000);
    expect(body["isTargeted"]).toBe(false);

    /* Latest's SRI and bytes must always come from a fresh config pair. */
    expect(res.headers["Cache-Control"]).toBe("no-store");

    /* And Vary keeps a shared cache from reusing them for identified fetches. */
    expect(res.headers["Vary"]).toBe(EXPECTED_CONFIG_VARY);

    /* No user-ref header arrived, so Redis was never consulted. */
    expect(consumeTargetMock).not.toHaveBeenCalled();
  });

  /*
   * The disabled response is a complete config a recorder can parse, so
   * it must carry the new fields too - with the refusing defaults.
   */
  test("the disabled response carries the new fields with feature-off values", async () => {
    getPolicyMock.mockResolvedValue(null as never);

    /*
     * The user-ref header IS sent here, deliberately: without it the
     * consumeTarget assertion below is vacuous (the endpoint could never
     * reach Redis), and a refactor that consumes the one-shot target
     * while the application is disabled would slip through.
     */
    const body: JSONObject = await callConfigRoute(
      buildRequest({ [SESSION_REPLAY_USER_REF_HEADER]: "user-42" }),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(false);
    expect(body["tracePropagationOrigins"]).toEqual([]);
    expect(body["sameOriginTracePropagation"]).toBe(false);
    expect(body["lcpBudgetMs"]).toBe(0);
    expect(body["longTaskBudgetMs"]).toBe(0);
    expect(body["slowRequestBudgetMs"]).toBe(0);
    expect(body["isTargeted"]).toBe(false);

    /*
     * And the one-shot target is NOT consumed by a disabled application -
     * it should still be waiting when the application is switched on.
     */
    expect(consumeTargetMock).not.toHaveBeenCalled();
  });

  test("a matching target flips isTargeted and makes the response uncacheable", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);
    consumeTargetMock.mockResolvedValue(true as never);

    const res: FakeResponse = buildResponse();
    const body: JSONObject = await callConfigRoute(
      buildRequest({
        [SESSION_REPLAY_USER_REF_HEADER]:
          encodeURIComponent("jane@example.com"),
      }),
      res,
    );

    expect(body["isTargeted"]).toBe(true);

    /*
     * A cached isTargeted:true would re-arm capture on every reload for
     * five minutes, turning "the next session" into "every session".
     */
    expect(res.headers["Cache-Control"]).toBe("no-store");

    /* The recorder encodes; the server must match on the DECODED value. */
    expect(consumeTargetMock).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      appIdentifier: APP_IDENTIFIER,
      userRef: "jane@example.com",
    });
  });

  test("an identified fetch is uncacheable even when untargeted", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);
    consumeTargetMock.mockResolvedValue(false as never);

    const res: FakeResponse = buildResponse();
    const body: JSONObject = await callConfigRoute(
      buildRequest({ [SESSION_REPLAY_USER_REF_HEADER]: "user-42" }),
      res,
    );

    expect(body["isTargeted"]).toBe(false);

    /*
     * no-store even though nothing matched: the support flow is "arm the
     * target, ask the user to reload", and a cached isTargeted:false
     * would swallow that reload for up to max-age seconds.
     */
    expect(res.headers["Cache-Control"]).toBe("no-store");
    expect(consumeTargetMock).toHaveBeenCalledTimes(1);
  });

  /*
   * WHY a config says enabled:false.
   *
   * The disabled response is deliberately a well-formed config rather than an
   * error, so a recorder that cannot parse one refuses to record. The cost of
   * that was a single answer for five very different causes: from a browser,
   * an instance kill switch, a deployment whose recorder bundle was never
   * built, an application somebody switched off and a Redis outage were all
   * "enabled: false" and nothing else - and no amount of dashboard
   * configuration fixes three of them.
   */
  test("a disabled application says WHY it is disabled", async () => {
    getPolicyMock.mockResolvedValue(null as never);

    const res: FakeResponse = buildResponse();
    const body: JSONObject = await callConfigRoute(buildRequest(), res);

    expect(body["enabled"]).toBe(false);
    expect(body["disabledReason"]).toBe("not-enabled-for-application");
    expect(res.headers["Cache-Control"]).toBe("no-store");
  });

  /*
   * Fail closed AND say that it failed. A policy lookup that throws produced
   * a response identical to "this application is switched off", which sent
   * the customer to a settings page that was already correct.
   */
  test("a policy lookup that throws is reported as unavailable, not as disabled", async () => {
    getPolicyMock.mockRejectedValue(new Error("redis down") as never);

    const res: FakeResponse = buildResponse();
    const body: JSONObject = await callConfigRoute(buildRequest(), res);

    expect(body["enabled"]).toBe(false);
    expect(body["disabledReason"]).toBe("policy-unavailable");
    expect(res.headers["Cache-Control"]).toBe("no-store");
  });

  /*
   * A live config has nothing to explain, and a stray disabledReason on one
   * would make the recorder log a warning about a policy that is working.
   */
  test("a live config carries no disabledReason", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(true);
    expect(body["disabledReason"]).toBeUndefined();
  });

  /*
   * Recorder diagnostics are off unless the deployment asks for them. This
   * script runs on customers' sites in their end users' browsers, so the
   * default has to be silence.
   */
  test("does not ask recorders to log when SESSION_REPLAY_DEBUG is unset", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);

    const live: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(live["debug"]).toBeUndefined();

    jest.clearAllMocks();
    consumeTargetMock.mockResolvedValue(false as never);
    getPolicyMock.mockResolvedValue(null as never);

    const disabled: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(disabled["debug"]).toBe(false);
  });

  describe("web and native recorder negotiation", () => {
    test("an absent recorder-kind header preserves the web artifact contract", async () => {
      getPolicyMock.mockResolvedValue(buildPolicy() as never);

      const body: JSONObject = await callConfigRoute(
        buildRequest(),
        buildResponse(),
      );

      expect(body["enabled"]).toBe(true);
      expect(body["recorderVersion"]).toBe(LATEST_RECORDER_VERSION);
      expect(getRecorderVersionMock).toHaveBeenCalledTimes(1);
      expect(getRecorderIntegrityMock).toHaveBeenCalledTimes(1);
    });

    test("returns latest with its current SRI", async () => {
      getRecorderVersionMock.mockReturnValue(LATEST_RECORDER_VERSION);
      getRecorderIntegrityMock.mockReturnValue(RECORDER_INTEGRITY);
      getPolicyMock.mockResolvedValue(buildPolicy() as never);

      const body: JSONObject = await callConfigRoute(
        buildRequest(),
        buildResponse(),
      );

      expect(body["recorderVersion"]).toBe(LATEST_RECORDER_VERSION);
      expect(body["recorderIntegrity"]).toBe(RECORDER_INTEGRITY);
    });

    test("an explicit dom kind follows the same web path", async () => {
      getPolicyMock.mockResolvedValue(buildPolicy() as never);

      const body: JSONObject = await callConfigRoute(
        buildRequest({ [SESSION_REPLAY_RECORDER_KIND_HEADER]: "dom" }),
        buildResponse(),
      );

      expect(body["enabled"]).toBe(true);
      expect(body["recorderVersion"]).toBe(LATEST_RECORDER_VERSION);
      expect(getRecorderVersionMock).toHaveBeenCalledTimes(1);
    });

    test("native config is enabled without loading a BrowserRecorder version or integrity", async () => {
      getPolicyMock.mockResolvedValue(buildPolicy() as never);

      const res: FakeResponse = buildResponse();
      const body: JSONObject = await callConfigRoute(
        buildRequest({
          [SESSION_REPLAY_RECORDER_KIND_HEADER]: "rn-view-tree",
          [SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER]: "com.example.checkout",
        }),
        res,
      );

      expect(body["enabled"]).toBe(true);
      expect(body["recorderVersion"]).toBe("");
      expect(getRecorderVersionMock).not.toHaveBeenCalled();
      expect(getRecorderIntegrityMock).not.toHaveBeenCalled();
      expect(res.headers["Vary"]).toBe(EXPECTED_CONFIG_VARY);
    });

    test("native config remains available when no BrowserRecorder artifact exists", async () => {
      getRecorderVersionMock.mockImplementation((): null => {
        return null;
      });
      getPolicyMock.mockResolvedValue(buildPolicy() as never);

      const body: JSONObject = await callConfigRoute(
        buildRequest({
          [SESSION_REPLAY_RECORDER_KIND_HEADER]: "rn-view-tree",
          [SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER]: "com.example.checkout",
        }),
        buildResponse(),
      );

      expect(body["enabled"]).toBe(true);
      expect(body["disabledReason"]).toBeUndefined();
      expect(getRecorderVersionMock).not.toHaveBeenCalled();
    });

    test("web config still fails closed when its BrowserRecorder artifact is missing", async () => {
      getRecorderVersionMock.mockReturnValueOnce(null as never);

      const body: JSONObject = await callConfigRoute(
        buildRequest(),
        buildResponse(),
      );

      expect(body["enabled"]).toBe(false);
      expect(body["disabledReason"]).toBe("recorder-not-built");
      expect(getPolicyMock).not.toHaveBeenCalled();
    });

    test.each([
      "",
      "DOM",
      "RN-VIEW-TREE",
      " rn-view-tree",
      "rn-view-tree ",
      "mobile",
      "unknown",
    ])("rejects unsupported recorder-kind header %j", async (kind: string) => {
      const res: FakeResponse = buildResponse();
      const body: JSONObject = await callConfigRoute(
        buildRequest({ [SESSION_REPLAY_RECORDER_KIND_HEADER]: kind }),
        res,
      );

      expect(body["error"]).toBe("unsupported-recorder-kind");
      expect(
        (
          sendJsonMock.mock.calls[0]?.[3] as {
            statusCode: { toNumber: () => number };
          }
        ).statusCode.toNumber(),
      ).toBe(400);
      expect(getPolicyMock).not.toHaveBeenCalled();
      expect(getRecorderVersionMock).not.toHaveBeenCalled();
      expect(res.headers["Cache-Control"]).toBe("no-store");
      expect(res.headers["Vary"]).toBe(EXPECTED_CONFIG_VARY);
    });

    test.each([
      ["missing", undefined],
      ["empty", ""],
      ["single-label", "checkout"],
      ["path-shaped", "../checkout"],
      ["wildcard", "com.example.*"],
    ])(
      "rejects a %s native mobile app identifier",
      async (_name: string, identifier: string | undefined) => {
        const headers: Record<string, string> = {
          [SESSION_REPLAY_RECORDER_KIND_HEADER]: "rn-view-tree",
        };

        if (identifier !== undefined) {
          headers[SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER] = identifier;
        }

        const body: JSONObject = await callConfigRoute(
          buildRequest(headers),
          buildResponse(),
        );

        expect(body["error"]).toBe("invalid-mobile-app-identifier");
        expect(getPolicyMock).not.toHaveBeenCalled();
        expect(getRecorderVersionMock).not.toHaveBeenCalled();
      },
    );
  });

  test("malformed percent-encoding matches the literal header value instead of erroring", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);

    await callConfigRoute(
      /* "%E0%A4%A" is a truncated escape: decodeURIComponent throws. */
      buildRequest({ [SESSION_REPLAY_USER_REF_HEADER]: "user-%E0%A4%A" }),
      buildResponse(),
    );

    expect(consumeTargetMock).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      appIdentifier: APP_IDENTIFIER,
      userRef: "user-%E0%A4%A",
    });
  });
});

/*
 * Audit finding ingest-9: "not-enabled-for-application" covered four
 * different switches. The disabledReason keeps the recorder's closed
 * vocabulary and an additive disabledDetail names the switch.
 */
describe("GET /session-replay/v1/config names the switch that is off", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    getRecorderVersionMock.mockImplementation((): string => {
      return LATEST_RECORDER_VERSION;
    });
    getRecorderIntegrityMock.mockImplementation((): null => {
      return null;
    });
    consumeTargetMock.mockResolvedValue(false as never);
    updateLastSeenMock.mockResolvedValue(undefined as never);
    bytesUsedTodayMock.mockResolvedValue(0 as never);
    bytesUsedThisMonthMock.mockResolvedValue(0 as never);
  });

  test("a switched-off project is reported as project-not-allowed", async () => {
    resolvePolicyMock.mockResolvedValueOnce({
      policy: null,
      refusal: "project-not-allowed",
    } as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(false);
    expect(body["disabledReason"]).toBe("not-enabled-for-application");
    expect(body["disabledDetail"]).toBe("project-not-allowed");
  });

  test("a switched-off application is reported as application-not-enabled", async () => {
    getPolicyMock.mockResolvedValue(null as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["disabledDetail"]).toBe("application-not-enabled");
  });

  test("a live config carries no disabledDetail", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(true);
    expect(body["disabledDetail"]).toBeUndefined();
  });
});

/*
 * Audit finding ingest-10. Once a byte budget is spent every chunk is
 * refused, so a config that still said "enabled" made every page load run
 * rrweb, buffer, gzip and POST just to be told no. The config now answers a
 * complete disabled response with its own reason and the reset instant, and
 * no-store, so the first page load after the reset records.
 */
describe("GET /session-replay/v1/config pauses on an exhausted budget", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    getRecorderVersionMock.mockImplementation((): string => {
      return LATEST_RECORDER_VERSION;
    });
    getRecorderIntegrityMock.mockImplementation((): null => {
      return null;
    });
    consumeTargetMock.mockResolvedValue(false as never);
    updateLastSeenMock.mockResolvedValue(undefined as never);
    getPolicyMock.mockResolvedValue(buildPolicy() as never);
    bytesUsedTodayMock.mockResolvedValue(0 as never);
    bytesUsedThisMonthMock.mockResolvedValue(0 as never);
  });

  test("the project's daily budget spent means enabled:false with budget-exhausted", async () => {
    bytesUsedTodayMock.mockResolvedValue((1024 * 1024 * 1024) as never);

    const res: FakeResponse = buildResponse();
    const body: JSONObject = await callConfigRoute(buildRequest(), res);

    expect(body["enabled"]).toBe(false);
    expect(body["directive"]).toBe("stop");
    expect(body["disabledReason"]).toBe("budget-exhausted");
    expect(body["disabledDetail"]).toBe("project-daily-budget-exhausted");

    /* Resets at the next UTC midnight. */
    const resetsAt: Date = new Date(String(body["budgetResetsAt"]));
    expect(resetsAt.getTime()).toBeGreaterThan(Date.now());
    expect(resetsAt.getUTCHours()).toBe(0);
    expect(resetsAt.getUTCMinutes()).toBe(0);

    /* The fixed config URL never retains a stale policy or artifact SRI. */
    expect(res.headers["Cache-Control"]).toBe("no-store");
    expect(res.headers["Vary"]).toBe(EXPECTED_CONFIG_VARY);
  });

  test("the application's monthly budget spent is reported with its own detail", async () => {
    getPolicyMock.mockResolvedValue(
      buildPolicy({ monthlyBudgetInGB: 2 }) as never,
    );
    bytesUsedThisMonthMock.mockResolvedValue((2 * 1024 * 1024 * 1024) as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(false);
    expect(body["disabledReason"]).toBe("budget-exhausted");
    expect(body["disabledDetail"]).toBe("app-monthly-budget-exhausted");

    const resetsAt: Date = new Date(String(body["budgetResetsAt"]));
    expect(resetsAt.getUTCDate()).toBe(1);
    expect(bytesUsedThisMonthMock).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      rumApplicationId: RUM_APPLICATION_ID,
    });
  });

  test("an application with no monthly budget never consults the monthly counter", async () => {
    await callConfigRoute(buildRequest(), buildResponse());

    expect(bytesUsedThisMonthMock).not.toHaveBeenCalled();
  });

  test("an unreadable counter does NOT disable: the chunk gate fails closed on its own", async () => {
    bytesUsedTodayMock.mockResolvedValue(null as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(true);
  });

  test("usage under the budget is enabled with an uncacheable config", async () => {
    bytesUsedTodayMock.mockResolvedValue((512 * 1024 * 1024) as never);

    const res: FakeResponse = buildResponse();
    const body: JSONObject = await callConfigRoute(buildRequest(), res);

    expect(body["enabled"]).toBe(true);
    expect(res.headers["Cache-Control"]).toBe("no-store");
  });

  test("a budget pause still counts as the recorder being alive", async () => {
    bytesUsedTodayMock.mockResolvedValue((1024 * 1024 * 1024) as never);

    await callConfigRoute(buildRequest(), buildResponse());

    expect(updateLastSeenMock).toHaveBeenCalledWith(RUM_APPLICATION_ID);
  });
});

/*
 * RumApplication.sessionReplaySameOriginTracePropagation on the wire. The
 * recorder reads `sameOriginTracePropagation === true` and anything else as
 * off (fail closed), so every response this endpoint can produce must carry
 * an explicit boolean: the policy value while live, false whenever the
 * config says "disabled" - a disabled recorder must not be told to stamp
 * requests, whatever the application's switch says.
 */
describe("GET /session-replay/v1/config sameOriginTracePropagation", () => {
  function resetLiveMocks(): void {
    getRecorderVersionMock.mockImplementation((): string => {
      return LATEST_RECORDER_VERSION;
    });
    getRecorderIntegrityMock.mockImplementation((): null => {
      return null;
    });
    consumeTargetMock.mockResolvedValue(false as never);
    updateLastSeenMock.mockResolvedValue(undefined as never);
    bytesUsedTodayMock.mockResolvedValue(0 as never);
    bytesUsedThisMonthMock.mockResolvedValue(0 as never);
  }

  beforeEach(() => {
    jest.clearAllMocks();
    resetLiveMocks();
  });

  test("a live config carries the switch when it is on", async () => {
    getPolicyMock.mockResolvedValue(
      buildPolicy({ sameOriginTracePropagation: true }) as never,
    );

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(true);
    expect(body["sameOriginTracePropagation"]).toBe(true);
  });

  test("a live config carries the switch when it is off", async () => {
    getPolicyMock.mockResolvedValue(
      buildPolicy({ sameOriginTracePropagation: false }) as never,
    );

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(true);
    expect(body["sameOriginTracePropagation"]).toBe(false);
  });

  /*
   * The two switches are separate fields: turning same-origin off must not
   * empty the cross-origin list, and an empty list must not turn
   * same-origin off.
   */
  test("the switch and the cross-origin list travel independently", async () => {
    getPolicyMock.mockResolvedValue(
      buildPolicy({
        sameOriginTracePropagation: false,
        tracePropagationOrigins: ["https://api.example.com"],
      }) as never,
    );

    const off: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(off["sameOriginTracePropagation"]).toBe(false);
    expect(off["tracePropagationOrigins"]).toEqual(["https://api.example.com"]);

    jest.clearAllMocks();
    resetLiveMocks();
    getPolicyMock.mockResolvedValue(
      buildPolicy({
        sameOriginTracePropagation: true,
        tracePropagationOrigins: [],
      }) as never,
    );

    const on: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(on["sameOriginTracePropagation"]).toBe(true);
    expect(on["tracePropagationOrigins"]).toEqual([]);
  });

  test("a switched-off application answers false", async () => {
    getPolicyMock.mockResolvedValue(null as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(false);
    expect(body["sameOriginTracePropagation"]).toBe(false);
  });

  test("a switched-off project answers false", async () => {
    resolvePolicyMock.mockResolvedValueOnce({
      policy: null,
      refusal: "project-not-allowed",
    } as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["disabledDetail"]).toBe("project-not-allowed");
    expect(body["sameOriginTracePropagation"]).toBe(false);
  });

  test("a policy lookup that throws answers false", async () => {
    getPolicyMock.mockRejectedValue(new Error("postgres down") as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["disabledReason"]).toBe("policy-unavailable");
    expect(body["sameOriginTracePropagation"]).toBe(false);
  });

  test("an unbuilt recorder answers false", async () => {
    getRecorderVersionMock.mockReturnValueOnce(null as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["disabledReason"]).toBe("recorder-not-built");
    expect(body["sameOriginTracePropagation"]).toBe(false);
  });

  /*
   * The application's switch is on, but a budget pause is a disabled
   * config: the recorder stops, so it must not be told to stamp requests.
   */
  test("a budget pause answers false even while the application's switch is on", async () => {
    getPolicyMock.mockResolvedValue(
      buildPolicy({ sameOriginTracePropagation: true }) as never,
    );
    bytesUsedTodayMock.mockResolvedValue((1024 * 1024 * 1024) as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["disabledReason"]).toBe("budget-exhausted");
    expect(body["sameOriginTracePropagation"]).toBe(false);
  });

  test("every live and disabled answer carries an explicit boolean, never an absent field", async () => {
    const outcomes: Array<JSONObject> = [];

    for (const policy of [
      buildPolicy({ sameOriginTracePropagation: true }),
      buildPolicy({ sameOriginTracePropagation: false }),
      null,
    ]) {
      jest.clearAllMocks();
      resetLiveMocks();
      getPolicyMock.mockResolvedValue(policy as never);

      outcomes.push(await callConfigRoute(buildRequest(), buildResponse()));
    }

    expect(
      outcomes.map((body: JSONObject): unknown => {
        return body["sameOriginTracePropagation"];
      }),
    ).toEqual([true, false, false]);
  });
});

/*
 * What counts as frustration reaches the recorders on this response: the
 * browser recorder and the React Native one read the same field, and a
 * recorder that is told to stop still gets a complete config.
 */
describe("GET /session-replay/v1/config frustrationSignals", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    getRecorderVersionMock.mockImplementation((): string => {
      return LATEST_RECORDER_VERSION;
    });
    getRecorderIntegrityMock.mockImplementation((): null => {
      return null;
    });
    consumeTargetMock.mockResolvedValue(false as never);
    updateLastSeenMock.mockResolvedValue(undefined as never);
    bytesUsedTodayMock.mockResolvedValue(0 as never);
    bytesUsedThisMonthMock.mockResolvedValue(0 as never);
  });

  test("a live config carries the application's rules and signals as the gate read them", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(true);
    expect(body["frustrationSignals"]).toEqual(CUSTOM_FRUSTRATION_SIGNALS);
  });

  test("the React Native recorder gets the same signals as the browser one", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest({
        [SESSION_REPLAY_RECORDER_KIND_HEADER]: "rn-view-tree",
        [SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER]: "com.example.checkout",
      }),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(true);
    expect(body["frustrationSignals"]).toEqual(CUSTOM_FRUSTRATION_SIGNALS);
  });

  test("the disabled response carries the built-in rules, never an absent field", async () => {
    getPolicyMock.mockResolvedValue(null as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(false);
    expect(body["frustrationSignals"]).toEqual(
      toSessionReplayFrustrationSignalsConfig(
        getDefaultSessionReplayFrustrationSettings(),
      ),
    );
  });
});

/*
 * The replay policy's page rules (#7502) and readable event properties
 * (#7501) reach the recorders on this response, the empty lists too: the
 * browser recorder reads an absent field as every page recorded and no
 * property readable, and the server always says which.
 */
describe("GET /session-replay/v1/config pageRules and readableEventPropertyKeys", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    getRecorderVersionMock.mockImplementation((): string => {
      return LATEST_RECORDER_VERSION;
    });
    getRecorderIntegrityMock.mockImplementation((): null => {
      return null;
    });
    consumeTargetMock.mockResolvedValue(false as never);
    updateLastSeenMock.mockResolvedValue(undefined as never);
    bytesUsedTodayMock.mockResolvedValue(0 as never);
    bytesUsedThisMonthMock.mockResolvedValue(0 as never);
  });

  test("a live config carries the rules and the keys as the gate read them", async () => {
    getPolicyMock.mockResolvedValue(
      buildPolicy({
        pageRules: { recordOnly: ["/checkout*"], neverRecord: ["/admin*"] },
        readableEventPropertyKeys: ["step", "setup"],
      }) as never,
    );

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(true);
    expect(body["pageRules"]).toEqual({
      recordOnly: ["/checkout*"],
      neverRecord: ["/admin*"],
    });
    expect(body["readableEventPropertyKeys"]).toEqual(["step", "setup"]);
  });

  test("an application without them says so: every page, no readable property", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["pageRules"]).toEqual({ recordOnly: [], neverRecord: [] });
    expect(body["readableEventPropertyKeys"]).toEqual([]);
  });

  test("the disabled response needs neither: it records nothing", async () => {
    getPolicyMock.mockResolvedValue(null as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["enabled"]).toBe(false);
    expect(body["readableEventPropertyKeys"]).toBeUndefined();
  });
});

/*
 * Issue #12450. The loader asks for the policy on every full page load, and
 * a multi-page site loads several a minute per visitor, nearly all of them
 * answered with the policy the same browser got a moment before. A page that
 * names no visitor may now keep its live answer for a minute and revalidate
 * it by ETag; every other answer stays no-store.
 */
describe("GET /session-replay/v1/config lets a browser keep an anonymous policy", () => {
  const BUILD: string = "AbCdEf0123456789";
  const NEXT_BUILD: string = "ZyXwVu9876543210";

  beforeEach(() => {
    jest.clearAllMocks();
    getRecorderVersionMock.mockImplementation((): string => {
      return LATEST_RECORDER_VERSION;
    });
    getRecorderIntegrityMock.mockImplementation((): string => {
      return RECORDER_INTEGRITY;
    });
    getRecorderContentHashMock.mockImplementation((): string => {
      return BUILD;
    });
    consumeTargetMock.mockResolvedValue(false as never);
    updateLastSeenMock.mockResolvedValue(undefined as never);
    bytesUsedTodayMock.mockResolvedValue(0 as never);
    bytesUsedThisMonthMock.mockResolvedValue(0 as never);
    getPolicyMock.mockResolvedValue(buildPolicy() as never);
  });

  afterEach(() => {
    /* The other suites expect no content hash, as the mock starts. */
    getRecorderContentHashMock.mockImplementation((): null => {
      return null;
    });
  });

  /* One full answer: its body and the headers it went out with. */
  async function answer(
    headers?: Record<string, string>,
  ): Promise<{ body: JSONObject; res: FakeResponse }> {
    sendJsonMock.mockClear();

    const res: FakeResponse = buildResponse();
    const body: JSONObject = await callConfigRoute(buildRequest(headers), res);

    return { body: body, res: res };
  }

  /* A browser's revalidation: the request, with no assertion on the answer. */
  async function revalidate(
    etag: string,
    headers?: Record<string, string>,
  ): Promise<FakeResponse> {
    sendJsonMock.mockClear();

    const res: FakeResponse = buildResponse();

    await invokeConfigRoute(
      buildRequest({ "if-none-match": etag, ...headers }),
      res,
    );

    return res;
  }

  /*
   * REGRESSION: every answer was no-store, so a visitor walking through
   * five pages made five authenticated policy requests, each a round trip
   * before the recorder could start on the page.
   */
  test("a live answer to a page that names no visitor may be kept for a minute", async () => {
    const { body, res } = await answer();

    expect(body["enabled"]).toBe(true);
    expect(body["recorderArtifactHash"]).toBe(BUILD);
    expect(res.headers["Cache-Control"]).toBe("private, max-age=60");
    expect(res.headers["ETag"]).toMatch(/^W\/"[A-Za-z0-9_-]{43}"$/);
    expect(res.headers["Vary"]).toBe(EXPECTED_CONFIG_VARY);
  });

  test("the same policy has the same ETag, and any change to it a new one", async () => {
    const first: string = (await answer()).res.headers["ETag"] as string;
    const again: string = (await answer()).res.headers["ETag"] as string;

    expect(again).toBe(first);

    getPolicyMock.mockResolvedValue(
      buildPolicy({
        maskingMode: SessionReplayMaskingMode.MaskInputsOnly,
      }) as never,
    );
    const masking: string = (await answer()).res.headers["ETag"] as string;

    getPolicyMock.mockResolvedValue(
      buildPolicy({
        pageRules: { recordOnly: [], neverRecord: ["/account"] },
      }) as never,
    );
    const pageRule: string = (await answer()).res.headers["ETag"] as string;

    getPolicyMock.mockResolvedValue(buildPolicy() as never);
    getRecorderContentHashMock.mockImplementation((): string => {
      return NEXT_BUILD;
    });
    const upgrade: string = (await answer()).res.headers["ETag"] as string;

    expect(new Set([first, masking, pageRule, upgrade]).size).toBe(4);
  });

  test("a revalidation of an unchanged policy is a 304 with no body", async () => {
    const etag: string = (await answer()).res.headers["ETag"] as string;

    const res: FakeResponse = await revalidate(etag);

    expect(res.statusCode).toBe(304);
    expect(res.ended).toBe(true);
    expect(sendJsonMock).not.toHaveBeenCalled();

    /* A 304 carries what the 200 would have: the browser refreshes its copy. */
    expect(res.headers["Cache-Control"]).toBe("private, max-age=60");
    expect(res.headers["ETag"]).toBe(etag);
    expect(res.headers["Vary"]).toBe(EXPECTED_CONFIG_VARY);

    /* A revalidating recorder is a recorder loaded on the site. */
    expect(updateLastSeenMock).toHaveBeenCalledTimes(2);
  });

  test("a revalidation names the tag the way a browser or proxy may: weak, strong, or in a list", async () => {
    const etag: string = (await answer()).res.headers["ETag"] as string;
    const opaque: string = etag.replace(/^W\//, "");

    for (const sent of [opaque, `W/"stale", ${etag}`, "*"]) {
      expect((await revalidate(sent)).statusCode).toBe(304);
    }
  });

  test("a revalidation after the policy changed gets the new policy in full", async () => {
    const etag: string = (await answer()).res.headers["ETag"] as string;

    getPolicyMock.mockResolvedValue(
      buildPolicy({
        maskingMode: SessionReplayMaskingMode.MaskInputsOnly,
      }) as never,
    );

    const res: FakeResponse = await revalidate(etag);

    expect(res.statusCode).toBeUndefined();
    expect(sendJsonMock).toHaveBeenCalledTimes(1);
    expect((sendJsonMock.mock.calls[0]?.[2] as JSONObject)["maskingMode"]).toBe(
      SessionReplayMaskingMode.MaskInputsOnly,
    );
    expect(res.headers["ETag"]).not.toBe(etag);
    expect(res.headers["Cache-Control"]).toBe("private, max-age=60");
  });

  /*
   * After an upgrade the kept answer names a build the server no longer
   * serves; the loader's retry revalidates, and must get the new one.
   */
  test("a revalidation after an upgrade gets the new build's hash", async () => {
    const etag: string = (await answer()).res.headers["ETag"] as string;

    getRecorderContentHashMock.mockImplementation((): string => {
      return NEXT_BUILD;
    });

    const res: FakeResponse = await revalidate(etag);

    expect(res.statusCode).toBeUndefined();
    expect(
      (sendJsonMock.mock.calls[0]?.[2] as JSONObject)["recorderArtifactHash"],
    ).toBe(NEXT_BUILD);
  });

  /*
   * Targeting answers "record this user's NEXT session" exactly once, on a
   * request that names the user: a kept answer would swallow the reload a
   * support agent asks for, or record every reload instead of one.
   */
  test("a fetch that names a visitor is never kept, and never answered 304", async () => {
    const etag: string = (await answer()).res.headers["ETag"] as string;

    const res: FakeResponse = await revalidate(etag, {
      [SESSION_REPLAY_USER_REF_HEADER]: "user-42",
    });

    expect(res.statusCode).toBeUndefined();
    expect(sendJsonMock).toHaveBeenCalledTimes(1);
    expect(res.headers["Cache-Control"]).toBe("no-store");
    expect(res.headers["ETag"]).toBeUndefined();
    expect(consumeTargetMock).toHaveBeenCalledTimes(1);
  });

  test("a targeted answer is never kept", async () => {
    consumeTargetMock.mockResolvedValue(true as never);

    const { body, res } = await answer({
      [SESSION_REPLAY_USER_REF_HEADER]: "user-42",
    });

    expect(body["isTargeted"]).toBe(true);
    expect(res.headers["Cache-Control"]).toBe("no-store");
    expect(res.headers["ETag"]).toBeUndefined();
  });

  /*
   * Without a content hash the loader injects the mutable latest/recorder.js
   * with this answer's SRI hash, which a kept answer could pair with newer
   * bytes after an upgrade.
   */
  test("an answer that names no content-hashed build is never kept, and never answered 304", async () => {
    getRecorderContentHashMock.mockImplementation((): null => {
      return null;
    });

    const res: FakeResponse = await revalidate("*");

    expect(res.statusCode).toBeUndefined();
    expect(sendJsonMock).toHaveBeenCalledTimes(1);
    expect(res.headers["Cache-Control"]).toBe("no-store");
    expect(res.headers["ETag"]).toBeUndefined();
  });

  /* The mobile recorders refresh on their own clock, past any cache. */
  test("an answer to the React Native recorder is never kept", async () => {
    const res: FakeResponse = await revalidate("*", {
      [SESSION_REPLAY_RECORDER_KIND_HEADER]: "rn-view-tree",
      [SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER]: "com.example.checkout",
    });

    expect(res.statusCode).toBeUndefined();
    expect((sendJsonMock.mock.calls[0]?.[2] as JSONObject)["enabled"]).toBe(
      true,
    );
    expect(res.headers["Cache-Control"]).toBe("no-store");
    expect(res.headers["ETag"]).toBeUndefined();
  });

  /*
   * An answer that says stop must not outlive its cause: the page load
   * after the application is switched back on, the budget resets or Redis
   * comes back has to ask again, and record.
   */
  test.each<[string, () => void]>([
    [
      "the application is switched off",
      (): void => {
        getPolicyMock.mockResolvedValue(null as never);
      },
    ],
    [
      "the policy cannot be read",
      (): void => {
        getPolicyMock.mockRejectedValue(new Error("redis down") as never);
      },
    ],
    [
      "the daily budget is spent",
      (): void => {
        bytesUsedTodayMock.mockResolvedValue((1024 * 1024 * 1024) as never);
      },
    ],
  ])(
    "an answer that says stop because %s is never kept, and never answered 304",
    async (_label: string, arrange: () => void) => {
      arrange();

      const res: FakeResponse = await revalidate("*");
      const body: JSONObject = sendJsonMock.mock.calls[0]?.[2] as JSONObject;

      expect(res.statusCode).toBeUndefined();
      expect(body["enabled"]).toBe(false);
      expect(body["directive"]).toBe("stop");
      expect(res.headers["Cache-Control"]).toBe("no-store");
      expect(res.headers["ETag"]).toBeUndefined();
    },
  );
});

describe("immutable content-hashed recorder artifact delivery", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    getRecorderVersionMock.mockReturnValue(LATEST_RECORDER_VERSION);
    getRecorderIntegrityMock.mockReturnValue(RECORDER_INTEGRITY);
    getRecorderContentHashMock.mockReturnValue("AbCdEf0123456789");
    consumeTargetMock.mockResolvedValue(false as never);
    updateLastSeenMock.mockResolvedValue(undefined as never);
    bytesUsedTodayMock.mockResolvedValue(0 as never);
    bytesUsedThisMonthMock.mockResolvedValue(0 as never);
  });

  test("advertises recorderArtifactHash in /config for dom clients", async () => {
    getPolicyMock.mockResolvedValue(buildPolicy() as never);

    const body: JSONObject = await callConfigRoute(
      buildRequest(),
      buildResponse(),
    );

    expect(body["recorderArtifactHash"]).toBe("AbCdEf0123456789");
  });

  test("serves /session-replay/latest/recorder.:hash.js with 1-year immutable caching when hash matches and 404 no-store when mismatched", async () => {
    const handlers: Array<unknown> =
      registeredGetHandlers["/session-replay/latest/recorder.:hash.js"] || [];
    // It sends the artifact after looking for the encodings beside it (#12519).
    const handler: (
      req: ExpressRequest,
      res: ExpressResponse,
    ) => void | Promise<void> = handlers[handlers.length - 1] as (
      req: ExpressRequest,
      res: ExpressResponse,
    ) => void | Promise<void>;

    expect(typeof handler).toBe("function");

    /* Matching hash -> 200 with public, max-age=31536000, immutable. */
    getImmutableRecorderPathMock.mockReturnValue("/tmp/recorder.js");
    const headers: Record<string, string> = {};
    const sendFile: MockedFn = jest.fn();
    const resMatch: {
      setHeader: (k: string, v: string) => void;
      sendFile: MockedFn;
      status: MockedFn;
      end: MockedFn;
    } = {
      setHeader: (k: string, v: string): void => {
        headers[k] = v;
      },
      sendFile: sendFile,
      status: jest.fn().mockReturnThis(),
      end: jest.fn(),
    };
    await handler(
      { params: { hash: "AbCdEf0123456789" } } as unknown as ExpressRequest,
      resMatch as unknown as ExpressResponse,
    );
    expect(sendFile).toHaveBeenCalledWith(
      "/tmp/recorder.js",
      expect.any(Function),
    );
    expect(headers["Cache-Control"]).toBe(
      "public, max-age=31536000, immutable",
    );

    /* Mismatched hash -> 404 with no-store. */
    getImmutableRecorderPathMock.mockReturnValue(null);
    const missHeaders: Record<string, string> = {};
    const endMiss: MockedFn = jest.fn();
    const statusMiss: MockedFn = jest.fn(() => {
      return { end: endMiss };
    });
    const resMiss: {
      setHeader: (k: string, v: string) => void;
      status: MockedFn;
    } = {
      setHeader: (k: string, v: string): void => {
        missHeaders[k] = v;
      },
      status: statusMiss,
    };
    await handler(
      { params: { hash: "stalehash00000000" } } as unknown as ExpressRequest,
      resMiss as unknown as ExpressResponse,
    );
    expect(statusMiss).toHaveBeenCalledWith(404);
    expect(endMiss).toHaveBeenCalledTimes(1);
    expect(missHeaders["Cache-Control"]).toBe("no-store");
  });
});
