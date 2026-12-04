import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ObjectID from "Common/Types/ObjectID";

/*
 * The two deployment-level switches of session replay, as a server reads
 * them from its environment (#12877):
 *
 *   SESSION_REPLAY_ENABLED_BY_DEFAULT   whether this deployment offers
 *                                       replay at all. Off unless true: the
 *                                       one default Docker Compose's
 *                                       config.env, the Helm chart's
 *                                       sessionReplay.enabledByDefault and
 *                                       the code ship. It read `!== "false"`
 *                                       up to 18.4.0, so a Helm install,
 *                                       which set nothing, recorded.
 *   SESSION_REPLAY_INGEST_ENABLED       the kill switch: false refuses every
 *                                       upload. It did nothing on Docker
 *                                       Compose until the app took it from
 *                                       config.env.
 *
 * Each case loads Telemetry/Config, and the ingest service that reads it,
 * afresh, as a server starting with that environment: the flags are read
 * once, when the module loads.
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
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

jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn().mockReturnValue(null),
      isConnected: jest.fn().mockReturnValue(false),
    },
  };
});

jest.mock("Common/Server/Services/RumSessionService", () => {
  return {
    __esModule: true,
    default: { model: { tableName: "RumSessionV1" } },
  };
});

jest.mock("Common/Server/Services/RumSessionChunkService", () => {
  return {
    __esModule: true,
    default: { model: { tableName: "RumSessionChunkV1" } },
  };
});

jest.mock("Common/Server/Utils/SessionReplay/SessionReplayGateCache", () => {
  return {
    __esModule: true,
    default: {
      getPolicy: jest.fn(),
      resolvePolicy: jest.fn(async (): Promise<unknown> => {
        return { policy: null, refusal: "application-not-enabled" };
      }),
      isOriginAllowed: jest.fn().mockReturnValue(true),
      markProjectDisabled: jest.fn(),
      clearCache: jest.fn(),
    },
    // The gate reads it to pick a refusal's counter bucket.
    SessionReplayPolicyRefusal: {
      ProjectNotAllowed: "project-not-allowed",
      ApplicationNotEnabled: "application-not-enabled",
      ApplicationUnknown: "application-unknown",
      ProjectKilled: "project-killed",
      IdentifierMissing: "app-identifier-missing",
    },
  };
});

jest.mock("Common/Server/Utils/Telemetry/TelemetryFanInWriter", () => {
  return {
    __esModule: true,
    default: {
      submit: jest.fn(),
    },
    pushObservedAck: (
      pendingAcks: Array<Promise<void>>,
      flushed: Promise<void>,
    ): void => {
      pendingAcks.push(flushed);
    },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/SessionReplayScrubService",
  () => {
    return {
      __esModule: true,
      default: {
        loadRules: jest.fn(),
        scrubEvents: jest.fn(),
        scrubTags: jest.fn((data: { tags: Record<string, string> }) => {
          return data.tags;
        }),
      },
    };
  },
);

jest.mock("../../FeatureSet/Telemetry/Utils/SessionReplayChunkStore", () => {
  return {
    __esModule: true,
    default: {
      storeBody: jest.fn(),
      readBody: jest.fn(),
      deleteBody: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Utils/SessionReplayRateLimiter", () => {
  return {
    __esModule: true,
    default: {
      consumeChunk: jest.fn(),
      getBytesUsedToday: jest.fn(),
    },
    SessionReplayLimitOutcome: {
      Allowed: "allowed",
      RateLimited: "rate-limited",
      BudgetExhausted: "budget-exhausted",
      CounterUnavailable: "counter-unavailable",
    },
    SessionReplayLimit: {
      ChunkRate: "chunk-rate",
      DailyBytes: "daily-bytes",
      MonthlyBytes: "monthly-bytes",
    },
  };
});

type ConfigModule = typeof import("../../FeatureSet/Telemetry/Config");
type ServiceModule =
  typeof import("../../FeatureSet/Telemetry/Services/SessionReplayIngestService");
type MockedFn = ReturnType<typeof jest.fn>;

interface LoadedService {
  config: ConfigModule;
  service: ServiceModule;
  submit: MockedFn;
  getPolicy: MockedFn;
  consumeChunk: MockedFn;
}

const SWITCHES: Array<string> = [
  "SESSION_REPLAY_ENABLED_BY_DEFAULT",
  "SESSION_REPLAY_INGEST_ENABLED",
];

const setSwitches: (env: Record<string, string>) => void = (
  env: Record<string, string>,
): void => {
  for (const name of SWITCHES) {
    delete process.env[name];
  }
  Object.assign(process.env, env);
};

// Config, loaded afresh as a server starting with env.
const loadConfig: (env: Record<string, string>) => ConfigModule = (
  env: Record<string, string>,
): ConfigModule => {
  setSwitches(env);

  let config: ConfigModule | undefined = undefined;

  jest.isolateModules(() => {
    config = jest.requireActual(
      "../../FeatureSet/Telemetry/Config",
    ) as ConfigModule;
  });

  return config!;
};

/*
 * Config and the ingest service that reads it, loaded afresh as a server
 * starting with env, with the mocks the service was loaded with.
 */
const loadService: (env: Record<string, string>) => LoadedService = (
  env: Record<string, string>,
): LoadedService => {
  setSwitches(env);

  let loaded: LoadedService | undefined = undefined;

  jest.isolateModules(() => {
    loaded = {
      config: jest.requireActual(
        "../../FeatureSet/Telemetry/Config",
      ) as ConfigModule,
      service: jest.requireActual(
        "../../FeatureSet/Telemetry/Services/SessionReplayIngestService",
      ) as ServiceModule,
      submit: (
        jest.requireMock(
          "Common/Server/Utils/Telemetry/TelemetryFanInWriter",
        ) as { default: { submit: MockedFn } }
      ).default.submit,
      getPolicy: (
        jest.requireMock(
          "Common/Server/Utils/SessionReplay/SessionReplayGateCache",
        ) as { default: { getPolicy: MockedFn } }
      ).default.getPolicy,
      consumeChunk: (
        jest.requireMock(
          "../../FeatureSet/Telemetry/Utils/SessionReplayRateLimiter",
        ) as { default: { consumeChunk: MockedFn } }
      ).default.consumeChunk,
    };
  });

  return loaded!;
};

afterEach(() => {
  setSwitches({});
});

describe("SESSION_REPLAY_ENABLED_BY_DEFAULT", () => {
  test("unset or empty, this deployment offers no session replay", () => {
    expect(loadConfig({}).SESSION_REPLAY_ENABLED_BY_DEFAULT).toBe(false);
    expect(
      loadConfig({ SESSION_REPLAY_ENABLED_BY_DEFAULT: "" })
        .SESSION_REPLAY_ENABLED_BY_DEFAULT,
    ).toBe(false);
  });

  test("false, as config.example.env and the Helm chart ship it, is off", () => {
    expect(
      loadConfig({ SESSION_REPLAY_ENABLED_BY_DEFAULT: "false" })
        .SESSION_REPLAY_ENABLED_BY_DEFAULT,
    ).toBe(false);
  });

  test("true turns it on, in any letter case and with spaces around it", () => {
    for (const value of ["true", "TRUE", " True "]) {
      expect({
        value,
        on: loadConfig({ SESSION_REPLAY_ENABLED_BY_DEFAULT: value })
          .SESSION_REPLAY_ENABLED_BY_DEFAULT,
      }).toEqual({ value, on: true });
    }
  });
});

describe("SESSION_REPLAY_INGEST_ENABLED", () => {
  const CHUNK_REQUEST: Parameters<
    ServiceModule["default"]["gateChunkRequest"]
  >[0] = {
    projectId: ObjectID.generate(),
    appIdentifier: "checkout-web",
    origin: "https://shop.example.com",
    sessionIds: ["a".repeat(32)],
    maxChunkIndex: 0,
    chunkCount: 1,
    payloadBytes: 7000,
  };

  test("unset, uploads are taken", () => {
    expect(loadConfig({}).SESSION_REPLAY_INGEST_ENABLED).toBe(true);
  });

  /*
   * One server, started with the switch off and replay offered, so the
   * refusal is the kill switch's own and not the deployment's default.
   */
  let switchedOff: LoadedService;

  beforeAll(() => {
    switchedOff = loadService({
      SESSION_REPLAY_ENABLED_BY_DEFAULT: "true",
      SESSION_REPLAY_INGEST_ENABLED: "false",
    });
  });

  test("false refuses every upload as ingest-disabled, before any policy or counter is read", async () => {
    const { config, service, getPolicy, consumeChunk } = switchedOff;

    expect(config.SESSION_REPLAY_INGEST_ENABLED).toBe(false);

    const decision: Awaited<
      ReturnType<ServiceModule["default"]["gateChunkRequest"]>
    > = await service.default.gateChunkRequest(CHUNK_REQUEST);

    expect(decision.outcome).toBe(service.SessionReplayGateOutcome.Stop);
    expect(decision.directive).toBe("stop");
    expect(decision.reason).toBe("ingest-disabled");
    expect(getPolicy).not.toHaveBeenCalled();
    expect(consumeChunk).not.toHaveBeenCalled();
  });

  test("false drops a chunk already on the queue rather than storing it", async () => {
    const { service, submit, getPolicy } = switchedOff;

    await service.default.processFromQueue({
      projectId: ObjectID.generate().toString(),
      appIdentifier: "checkout-web",
      inlineBodyBase64: Buffer.from("irrelevant").toString("base64"),
      serverReceiveUnixMs: 1_800_000_020_000,
      samplePercentageAtCapture: 100,
      countryCode: "GB",
    });

    expect(submit).not.toHaveBeenCalled();
    expect(getPolicy).not.toHaveBeenCalled();
  });
});
