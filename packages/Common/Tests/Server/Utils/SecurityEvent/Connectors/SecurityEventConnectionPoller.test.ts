import SecurityEventConnection from "../../../../../Models/DatabaseModels/SecurityEventConnection";
import Semaphore, {
  SemaphoreLockTimeoutError,
} from "../../../../../Server/Infrastructure/Semaphore";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "../../../../../Server/Services/OpenTelemetryIngestService";
import SecurityEventConnectionService from "../../../../../Server/Services/SecurityEventConnectionService";
import SecurityEventService from "../../../../../Server/Services/SecurityEventService";
import logger from "../../../../../Server/Utils/Logger";
import ConnectorErrorMessage from "../../../../../Server/Utils/SecurityEvent/ConnectorErrorMessage";
import SecurityEventConnectionPoller, {
  DEFAULT_CURSOR_OVERLAP_IN_MINUTES,
  DEFAULT_INITIAL_LOOKBACK_IN_MINUTES,
  MAX_CHUNK_MINUTES,
  MAX_DIAGNOSTIC_SAMPLES,
  MAX_EVENTS_PER_RUN,
  MAX_FETCH_REQUESTS,
  MAX_RANGE_MS,
  MIN_CHUNK_MINUTES,
  POLL_REQUEST_TIMEOUT_IN_MS,
  PollerOverrides,
  RecordedConnectionPollFailure,
  ResolvedFetchBudget,
  SECURITY_EVENT_SOURCE_LOCK_NAMESPACE,
} from "../../../../../Server/Utils/SecurityEvent/Connectors/SecurityEventConnectionPoller";
import SecurityEventConnectorRegistry from "../../../../../Server/Utils/SecurityEvent/Connectors/SecurityEventConnectorRegistry";
import {
  ConnectorFetchBudget,
  ConnectorFetchFailureSummary,
  ConnectorFetchOptions,
  ConnectorFetchResult,
  ConnectorFetchWindow,
  ConnectorTestOptions,
  ConnectorTestResult,
  SecurityConnectorSettings,
  SecurityEventConnector,
  attachConnectorChecks,
  attachConnectorFetchSummary,
} from "../../../../../Server/Utils/SecurityEvent/Connectors/Types";
import SecurityEventDedupe, {
  SecurityEventDedupeTimeoutError,
} from "../../../../../Server/Utils/SecurityEvent/SecurityEventDedupe";
import { SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE } from "../../../../../Server/Utils/SecurityEvent/SecurityEventStoreOnce";
import ThreatIntelEnricher from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import OneUptimeDate from "../../../../../Types/Date";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import QueryTimeoutException from "../../../../../Types/Exception/QueryTimeoutException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { SecurityConnectorCheck } from "../../../../../Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import {
  LEGACY_GOOGLE_SECOPS_CONNECTION_ID_ATTRIBUTE,
  SECURITY_CONNECTION_ID_ATTRIBUTE,
  SecurityEventConnectionRunOptions,
  SecurityEventConnectionRunResult,
} from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import SecurityEventConnectorProvider, {
  AllSecurityEventConnectorProviders,
} from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  SecurityEventConnectorDefinition,
  getSecurityEventConnectorDefinition,
} from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import NormalizedSecurityEvent from "../../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "../../../../../Types/SecurityEvent/OcsfSeverity";
import ServiceType from "../../../../../Types/Telemetry/ServiceType";
import { getJestSpyOn } from "../../../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * The generic poll loop behind every Security Event Connection, tested
 * with a fake connector injected through PollerOverrides so nothing here
 * depends on any one provider's HTTP behaviour. What is pinned is the
 * part that decides whether records are lost, duplicated or silently stop
 * flowing: the window arithmetic, when the cursor may move, how failures
 * are booked onto the connection row, the dedupe hand-off and the
 * source lock.
 *
 * The registry is mocked out so importing the poller does not drag every
 * provider connector (and its HTTP client) into this suite.
 */

jest.mock(
  "../../../../../Server/Utils/SecurityEvent/Connectors/SecurityEventConnectorRegistry",
  () => {
    return {
      __esModule: true,
      default: { getConnector: jest.fn() },
    };
  },
);

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CONNECTION_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SECOND_CONNECTION_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const PROVIDER: SecurityEventConnectorProvider =
  SecurityEventConnectorProvider.OktaSystemLog;
const DEFINITION: SecurityEventConnectorDefinition =
  getSecurityEventConnectorDefinition(PROVIDER)!;
const SECRET_VALUE: string = "ssws-token-9f8e7d6c5b4a";
const MINUTE_MS: number = 60 * 1000;
/*
 * Okta's catalog overlap (5 minutes) is deliberately not the default, so
 * the window tests below prove the poller uses the provider's own value.
 */
const OVERLAP_MINUTES: number = DEFINITION.cursorOverlapInMinutes;

const SETTINGS: SecurityConnectorSettings = {
  provider: PROVIDER,
  config: { orgUrl: "https://acme.okta.com" },
  secrets: { apiToken: SECRET_VALUE },
  alertingOnly: true,
};

function makeConnection(
  overrides: Partial<SecurityEventConnection> = {},
): SecurityEventConnection {
  const connection: SecurityEventConnection = new SecurityEventConnection();
  connection._id = CONNECTION_ID.toString();
  connection.projectId = PROJECT_ID;
  connection.name = "Okta production";
  connection.provider = PROVIDER;
  connection.config = SETTINGS.config;
  connection.secrets = JSON.stringify(SETTINGS.secrets);
  connection.alertingOnly = true;
  connection.pollIntervalInMinutes = 5;
  connection.isEnabled = true;
  Object.assign(connection, overrides);
  return connection;
}

function makeServiceMetadata(): TelemetryServiceMetadata {
  return {
    serviceName: DEFINITION.productName,
    primaryEntityId: new ObjectID("33333333-3333-4333-8333-333333333333"),
    primaryEntityType: ServiceType.OpenTelemetry,
    dataRententionInDays: 15,
    serviceRetentionConfig: null,
    serviceRetentionInDays: null,
    projectRetentionConfig: null,
    projectRetentionInDays: 15,
  };
}

function makeEvent(
  eventUid: string,
  time: Date = new Date(Date.now() - 10 * MINUTE_MS),
): NormalizedSecurityEvent {
  return {
    time,
    eventUid,
    categoryUid: 3,
    categoryName: "Identity & Access Management",
    classUid: 3002,
    className: "Authentication",
    activityName: "Logon",
    severityId: 1,
    severityName: OcsfSeverity.Informational,
    statusName: "Success",
    message: `Login ${eventUid}`,
    // Deliberately wrong: the poller must overwrite these from the catalog.
    vendorName: "connector-said-vendor",
    productName: "connector-said-product",
    ruleId: "",
    ruleName: "",
    mitreTactics: [],
    mitreTechniques: [],
    principalUser: "alice@example.com",
    principalHost: "",
    principalIp: "203.0.113.5",
    principalProcess: "",
    processName: "",
    processPath: "",
    processCommandLine: "",
    parentProcessName: "",
    parentProcessPath: "",
    parentProcessCommandLine: "",
    targetUser: "",
    targetHost: "",
    targetIp: "",
    targetPort: 0,
    targetResource: "",
    observables: ["alice@example.com", "203.0.113.5"],
    attributes: { "okta.eventType": "user.session.start" },
  };
}

function makeFetchResult(
  events: Array<NormalizedSecurityEvent>,
  overrides: Partial<ConnectorFetchResult> = {},
): ConnectorFetchResult {
  return {
    events,
    fetchedCount: events.length,
    rejectedCount: 0,
    failedCount: 0,
    complete: true,
    requestCount: 1,
    warnings: [],
    samples: events.map(
      (
        event: NormalizedSecurityEvent,
      ): { id: string; title: string; severity: string } => {
        return { id: event.eventUid, title: event.message, severity: "Info" };
      },
    ),
    ...overrides,
  };
}

interface FakeConnector {
  connector: SecurityEventConnector;
  fetchCalls: Array<{
    settings: SecurityConnectorSettings;
    window: ConnectorFetchWindow;
    options: ConnectorFetchOptions;
  }>;
  testCalls: Array<{
    settings: SecurityConnectorSettings;
    options: ConnectorTestOptions;
  }>;
  validateCalls: Array<SecurityConnectorSettings>;
}

/*
 * A connector whose every entry point is scripted: `fetch` is either the
 * result to resolve or the error to throw, `checks` is what testConnection
 * answers, `validate` is what validateSettings throws.
 */
function makeFakeConnector(script: {
  fetch?: ConnectorFetchResult | Error | undefined;
  checks?: Array<SecurityConnectorCheck> | undefined;
  validate?: Error | undefined;
}): FakeConnector {
  const fake: FakeConnector = {
    connector: {
      provider: PROVIDER,
      validateSettings: (settings: SecurityConnectorSettings): void => {
        fake.validateCalls.push(settings);
        if (script.validate) {
          throw script.validate;
        }
      },
      testConnection: (
        settings: SecurityConnectorSettings,
        options: ConnectorTestOptions,
      ): Promise<Array<SecurityConnectorCheck>> => {
        fake.testCalls.push({ settings, options });
        return Promise.resolve(script.checks || []);
      },
      fetchEvents: (
        settings: SecurityConnectorSettings,
        window: ConnectorFetchWindow,
        options: ConnectorFetchOptions,
      ): Promise<ConnectorFetchResult> => {
        fake.fetchCalls.push({ settings, window, options });
        if (script.fetch instanceof Error) {
          return Promise.reject(script.fetch);
        }
        return Promise.resolve(script.fetch || makeFetchResult([]));
      },
    },
    fetchCalls: [],
    testCalls: [],
    validateCalls: [],
  };

  return fake;
}

function overridesFor(fake: FakeConnector): PollerOverrides {
  return { connector: fake.connector, settings: SETTINGS };
}

function check(
  key: string,
  status: SecurityConnectorCheck["status"],
  message: string = `${key} ${status}`,
): SecurityConnectorCheck {
  return { key, name: `Check ${key}`, status, durationMs: 1, message };
}

type ConnectionUpdateCall = { id: ObjectID; data: JSONObject };

function updateCall(index: number = 0): ConnectionUpdateCall {
  const spy: jest.Mock =
    SecurityEventConnectionService.updateOneById as unknown as jest.Mock;
  expect(spy.mock.calls.length).toBeGreaterThan(index);
  return spy.mock.calls[index]![0] as ConnectionUpdateCall;
}

function findCheck(
  result: SecurityEventConnectionRunResult,
  key: string,
): SecurityConnectorCheck {
  const found: SecurityConnectorCheck | undefined = result.checks.find(
    (candidate: SecurityConnectorCheck): boolean => {
      return candidate.key === key;
    },
  );
  expect({ key, found: found !== undefined }).toEqual({ key, found: true });
  return found!;
}

let insertedRows: Array<JSONObject>;
let insertOptions: Array<unknown>;
let existingUids: Set<string>;
let dedupeCalls: Array<{
  projectId: ObjectID;
  vendorName: string;
  productName: string;
  ids: Array<string>;
}>;

beforeEach(() => {
  insertedRows = [];
  insertOptions = [];
  existingUids = new Set();
  dedupeCalls = [];

  getJestSpyOn(Semaphore, "lock").mockResolvedValue({});
  getJestSpyOn(Semaphore, "release").mockResolvedValue(undefined);
  getJestSpyOn(SecurityEventDedupe, "findExistingEventUids").mockImplementation(
    ((data: {
      projectId: ObjectID;
      vendorName: string;
      productName: string;
      ids: Array<string>;
    }): Promise<Set<string>> => {
      dedupeCalls.push(data);
      return Promise.resolve(existingUids);
    }) as never,
  );
  getJestSpyOn(OTelIngestService, "telemetryServiceFromName").mockResolvedValue(
    makeServiceMetadata() as never,
  );
  getJestSpyOn(ThreatIntelEnricher, "enrichNormalizedEvents").mockResolvedValue(
    {
      eventsMatched: 0,
    } as never,
  );
  getJestSpyOn(SecurityEventService, "insertJsonRows").mockImplementation(((
    rows: Array<JSONObject>,
    options: unknown,
  ): Promise<void> => {
    insertedRows.push(...rows);
    insertOptions.push(options);
    return Promise.resolve();
  }) as never);
  getJestSpyOn(
    SecurityEventConnectionService,
    "updateOneById",
  ).mockResolvedValue(undefined as never);
  getJestSpyOn(
    SecurityEventConnectionService,
    "getConnectorSettings",
  ).mockResolvedValue(SETTINGS as never);
  // Every run logs its warnings; failures log their errors. Keep the output quiet.
  getJestSpyOn(logger, "warn").mockImplementation((() => {
    return undefined;
  }) as never);
  getJestSpyOn(logger, "error").mockImplementation((() => {
    return undefined;
  }) as never);
  getJestSpyOn(logger, "info").mockImplementation((() => {
    return undefined;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  (
    SecurityEventConnectorRegistry.getConnector as unknown as jest.Mock
  ).mockReset();
});

describe("SecurityEventConnectionPoller constants", () => {
  test("the first window is a full day and the adaptive chunk runs from one minute to a day", () => {
    expect(DEFAULT_INITIAL_LOOKBACK_IN_MINUTES).toBe(24 * 60);
    expect(MAX_CHUNK_MINUTES).toBe(24 * 60);
    expect(MIN_CHUNK_MINUTES).toBe(1);
    expect(DEFAULT_CURSOR_OVERLAP_IN_MINUTES).toBe(1);
    expect(MAX_RANGE_MS).toBe(7 * 24 * 60 * 60 * 1000);
    expect(OVERLAP_MINUTES).not.toBe(DEFAULT_CURSOR_OVERLAP_IN_MINUTES);
  });

  test("every fetch is bounded in requests, records and time", () => {
    expect(MAX_FETCH_REQUESTS).toBeGreaterThan(0);
    expect(MAX_EVENTS_PER_RUN).toBeGreaterThan(0);
    expect(POLL_REQUEST_TIMEOUT_IN_MS).toBeGreaterThan(0);
    expect(MAX_DIAGNOSTIC_SAMPLES).toBeGreaterThan(0);
  });
});

describe("SecurityEventConnectionPoller.getWindow", () => {
  const NOW: Date = new Date("2026-09-10T12:00:00.000Z");

  test("a first poll (no cursor) looks back the default 24 hours", () => {
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection(),
        { type: "poll" },
        NOW,
      );

    expect(window.endTime.toISOString()).toBe(NOW.toISOString());
    expect(window.startTime.toISOString()).toBe(
      new Date(
        NOW.getTime() - DEFAULT_INITIAL_LOOKBACK_IN_MINUTES * MINUTE_MS,
      ).toISOString(),
    );
    expect(window.hasUsableCursor).toBe(false);
    expect(window.warnings).toEqual([]);
    expect(window.progressFrom?.toISOString()).toBe(
      window.startTime.toISOString(),
    );
    expect(window.chunkMinutes).toBe(MAX_CHUNK_MINUTES);
    expect(window.overlapInMinutes).toBe(OVERLAP_MINUTES);
  });

  test("a cursor poll starts the provider's overlap before the cursor and ends now", () => {
    const cursor: Date = new Date(NOW.getTime() - 5 * MINUTE_MS);
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({ cursor: cursor.toISOString() }),
        { type: "poll" },
        NOW,
      );

    expect(window.startTime.toISOString()).toBe(
      new Date(cursor.getTime() - OVERLAP_MINUTES * MINUTE_MS).toISOString(),
    );
    expect(window.endTime.toISOString()).toBe(NOW.toISOString());
    expect(window.hasUsableCursor).toBe(true);
    expect(window.warnings).toEqual([]);
    // The chunk counts only the new ground past the cursor, not the overlap.
    expect(window.progressFrom?.toISOString()).toBe(cursor.toISOString());
    expect(window.chunkMinutes).toBe(5);
  });

  test("a stale cursor is caught up in 24 hour chunks past the cursor with a warning", () => {
    /*
     * Review finding F1 correction: the chunk is measured from the cursor,
     * so a catch-up window is a day plus the overlap long (it used to be
     * exactly a day from the window start).
     */
    const cursor: Date = new Date(NOW.getTime() - 7 * 24 * 60 * MINUTE_MS);
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({ cursor: cursor.toISOString() }),
        { type: "poll" },
        NOW,
      );

    expect(window.hasUsableCursor).toBe(true);
    expect(window.endTime.getTime() - window.startTime.getTime()).toBe(
      (MAX_CHUNK_MINUTES + OVERLAP_MINUTES) * MINUTE_MS,
    );
    expect(window.endTime.toISOString()).toBe(
      new Date(cursor.getTime() + MAX_CHUNK_MINUTES * MINUTE_MS).toISOString(),
    );
    expect(window.endTime.getTime()).toBeLessThan(NOW.getTime());
    expect(window.chunkMinutes).toBe(MAX_CHUNK_MINUTES);
    expect(window.warnings).toEqual([
      "Catching up from the saved cursor in 24 hour windows. Later records will be fetched by subsequent polls.",
    ]);
  });

  test("a cursor exactly one chunk behind is not chunked", () => {
    // Review finding F1 correction: the chunk end is cursor + 24h, so a cursor exactly a day old lands it on now.
    const cursor: Date = new Date(
      NOW.getTime() - MAX_CHUNK_MINUTES * MINUTE_MS,
    );
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({ cursor: cursor.toISOString() }),
        { type: "poll" },
        NOW,
      );

    expect(window.endTime.toISOString()).toBe(NOW.toISOString());
    expect(window.warnings).toEqual([]);
    expect(window.chunkMinutes).toBe(MAX_CHUNK_MINUTES);
  });

  test("the chunk comes from the previous poll's nextChunkMinutes and is measured from the cursor", () => {
    const cursor: Date = new Date(NOW.getTime() - 3 * 24 * 60 * MINUTE_MS);
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 90 },
        }),
        { type: "poll" },
        NOW,
      );

    expect(window.startTime.toISOString()).toBe(
      new Date(cursor.getTime() - OVERLAP_MINUTES * MINUTE_MS).toISOString(),
    );
    expect(window.endTime.toISOString()).toBe(
      new Date(cursor.getTime() + 90 * MINUTE_MS).toISOString(),
    );
    expect(window.chunkMinutes).toBe(90);
    expect(window.warnings).toEqual([
      "Catching up from the saved cursor in 90 minute windows. Later records will be fetched by subsequent polls.",
    ]);
  });

  test("a chunk no longer than the overlap still ends after the cursor, so the cursor can always move forward", () => {
    /*
     * Review finding F1 correction: measured from the window start, a one
     * minute chunk with a 15 minute overlap would end 14 minutes BEFORE the
     * cursor, and neither a complete read nor a forced advance could move
     * the cursor forward again.
     */
    const cursor: Date = new Date(NOW.getTime() - 3 * 24 * 60 * MINUTE_MS);
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: MIN_CHUNK_MINUTES },
        }),
        { type: "poll" },
        NOW,
      );

    expect(OVERLAP_MINUTES).toBeGreaterThan(MIN_CHUNK_MINUTES);
    expect(window.endTime.getTime()).toBe(
      cursor.getTime() + MIN_CHUNK_MINUTES * MINUTE_MS,
    );
    expect(window.endTime.getTime()).toBeGreaterThan(cursor.getTime());
    expect(window.chunkMinutes).toBe(MIN_CHUNK_MINUTES);
  });

  test("a chunk longer than the time since the cursor ends now and records the minutes used, rounded up", () => {
    const cursor: Date = new Date(NOW.getTime() - 4.5 * MINUTE_MS);
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 720 },
        }),
        { type: "poll" },
        NOW,
      );

    expect(window.endTime.toISOString()).toBe(NOW.toISOString());
    expect(window.chunkMinutes).toBe(5);
    expect(window.warnings).toEqual([]);
  });

  test("without a usable cursor a narrowed chunk is measured from the start of the default window", () => {
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({
          cursor: "yesterday-ish",
          lastPollResult: { nextChunkMinutes: 30 },
        }),
        { type: "poll" },
        NOW,
      );

    const expectedStart: number =
      NOW.getTime() - DEFAULT_INITIAL_LOOKBACK_IN_MINUTES * MINUTE_MS;
    expect(window.hasUsableCursor).toBe(false);
    expect(window.startTime.getTime()).toBe(expectedStart);
    expect(window.endTime.getTime()).toBe(expectedStart + 30 * MINUTE_MS);
    expect(window.chunkMinutes).toBe(30);
    expect(window.warnings).toEqual([
      "The saved cursor is unreadable; polling the default 24 hour window.",
      "Catching up from the start of the default 24 hour window in 30 minute windows. Later records will be fetched by subsequent polls.",
    ]);
  });

  test("an unreadable cursor falls back to the default window with a warning", () => {
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({ cursor: "yesterday-ish" }),
        { type: "poll" },
        NOW,
      );

    expect(window.hasUsableCursor).toBe(false);
    expect(window.endTime.toISOString()).toBe(NOW.toISOString());
    expect(window.startTime.toISOString()).toBe(
      new Date(
        NOW.getTime() - DEFAULT_INITIAL_LOOKBACK_IN_MINUTES * MINUTE_MS,
      ).toISOString(),
    );
    expect(window.warnings).toHaveLength(1);
    expect(window.warnings[0]).toContain("unreadable");
  });

  test("a future cursor falls back to the default window with a warning", () => {
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({
          cursor: new Date(NOW.getTime() + 60 * MINUTE_MS).toISOString(),
        }),
        { type: "poll" },
        NOW,
      );

    expect(window.hasUsableCursor).toBe(false);
    expect(window.warnings).toHaveLength(1);
    expect(window.warnings[0]).toContain("in the future");
  });

  test("a test run reads the last 24 hours and ignores the cursor", () => {
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({
          cursor: new Date(NOW.getTime() - 5 * MINUTE_MS).toISOString(),
        }),
        { type: "test" },
        NOW,
      );

    expect(window.hasUsableCursor).toBe(false);
    expect(window.endTime.getTime() - window.startTime.getTime()).toBe(
      24 * 60 * MINUTE_MS,
    );
    expect(window.warnings).toEqual([]);
    // Only scheduled polls carry a chunk.
    expect(window.chunkMinutes).toBeUndefined();
  });

  test.each(["preview", "backfill"])(
    "a %s run uses exactly the requested range",
    (type: string) => {
      const startTime: string = "2026-09-08T00:00:00.000Z";
      const endTime: string = "2026-09-09T00:00:00.000Z";
      const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
        SecurityEventConnectionPoller.getWindow(
          makeConnection({
            cursor: new Date(NOW.getTime() - 5 * MINUTE_MS).toISOString(),
          }),
          {
            type: type as SecurityEventConnectionRunOptions["type"],
            startTime,
            endTime,
          },
          NOW,
        );

      expect(window.startTime.toISOString()).toBe(startTime);
      expect(window.endTime.toISOString()).toBe(endTime);
      expect(window.hasUsableCursor).toBe(false);
      // The user's range is never cut into chunks.
      expect(window.chunkMinutes).toBeUndefined();
      expect(window.warnings).toEqual([]);
    },
  );

  test("an end up to a minute in the future is tolerated for clock skew", () => {
    const window: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection(),
        {
          type: "preview",
          startTime: new Date(NOW.getTime() - 60 * MINUTE_MS).toISOString(),
          endTime: new Date(NOW.getTime() + 59 * 1000).toISOString(),
        },
        NOW,
      );

    expect(window.endTime.getTime()).toBeGreaterThan(NOW.getTime());
  });

  test.each<[string, Partial<SecurityEventConnectionRunOptions>]>([
    ["no range at all", {}],
    ["an unparseable start", { startTime: "soon", endTime: NOW.toISOString() }],
    [
      "an unparseable end",
      {
        startTime: new Date(NOW.getTime() - 60 * MINUTE_MS).toISOString(),
        endTime: "later",
      },
    ],
    [
      "start equal to end",
      { startTime: NOW.toISOString(), endTime: NOW.toISOString() },
    ],
    [
      "start after end",
      {
        startTime: NOW.toISOString(),
        endTime: new Date(NOW.getTime() - 60 * MINUTE_MS).toISOString(),
      },
    ],
    [
      "an end more than a minute in the future",
      {
        startTime: new Date(NOW.getTime() - 60 * MINUTE_MS).toISOString(),
        endTime: new Date(NOW.getTime() + 2 * MINUTE_MS).toISOString(),
      },
    ],
    [
      "a range longer than seven days",
      {
        startTime: new Date(NOW.getTime() - MAX_RANGE_MS - 1000).toISOString(),
        endTime: NOW.toISOString(),
      },
    ],
  ])(
    "rejects a preview/backfill range with %s",
    (_label: string, range: Partial<SecurityEventConnectionRunOptions>) => {
      for (const type of ["preview", "backfill"] as Array<
        SecurityEventConnectionRunOptions["type"]
      >) {
        expect(() => {
          SecurityEventConnectionPoller.getWindow(
            makeConnection(),
            { type, ...range },
            NOW,
          );
        }).toThrow(BadDataException);
        expect(() => {
          SecurityEventConnectionPoller.getWindow(
            makeConnection(),
            { type, ...range },
            NOW,
          );
        }).toThrow("Select a valid past time range of at most seven days.");
      }
    },
  );

  test.each<[string, JSONObject | null | undefined, number]>([
    ["no previous poll", undefined, MAX_CHUNK_MINUTES],
    ["a null result", null, MAX_CHUNK_MINUTES],
    ["a result without the field", { status: "success" }, MAX_CHUNK_MINUTES],
    ["the minimum", { nextChunkMinutes: MIN_CHUNK_MINUTES }, MIN_CHUNK_MINUTES],
    ["a narrowed chunk", { nextChunkMinutes: 90 }, 90],
    ["the maximum", { nextChunkMinutes: MAX_CHUNK_MINUTES }, MAX_CHUNK_MINUTES],
    ["zero", { nextChunkMinutes: 0 }, MAX_CHUNK_MINUTES],
    ["a negative value", { nextChunkMinutes: -5 }, MAX_CHUNK_MINUTES],
    [
      "more than a day",
      { nextChunkMinutes: MAX_CHUNK_MINUTES + 1 },
      MAX_CHUNK_MINUTES,
    ],
    ["a fraction", { nextChunkMinutes: 2.5 }, MAX_CHUNK_MINUTES],
    ["a string", { nextChunkMinutes: "90" }, MAX_CHUNK_MINUTES],
    ["NaN", { nextChunkMinutes: Number.NaN }, MAX_CHUNK_MINUTES],
    [
      "infinity",
      { nextChunkMinutes: Number.POSITIVE_INFINITY },
      MAX_CHUNK_MINUTES,
    ],
  ])(
    "the chunk limit read from %s",
    (
      _label: string,
      lastPollResult: JSONObject | null | undefined,
      expected: number,
    ) => {
      expect(
        SecurityEventConnectionPoller.getChunkLimitInMinutes(lastPollResult),
      ).toBe(expected);
    },
  );

  test("every catalog provider's own overlap is used, and an unknown provider gets the default", () => {
    for (const provider of AllSecurityEventConnectorProviders) {
      expect({
        provider,
        overlap:
          SecurityEventConnectionPoller.getCursorOverlapInMinutes(provider),
      }).toEqual({
        provider,
        overlap:
          getSecurityEventConnectorDefinition(provider)!.cursorOverlapInMinutes,
      });
    }

    expect(
      SecurityEventConnectionPoller.getCursorOverlapInMinutes("not-a-provider"),
    ).toBe(DEFAULT_CURSOR_OVERLAP_IN_MINUTES);
    expect(
      SecurityEventConnectionPoller.getCursorOverlapInMinutes(undefined),
    ).toBe(DEFAULT_CURSOR_OVERLAP_IN_MINUTES);
  });

  test("a range of exactly seven days is accepted", () => {
    expect(() => {
      SecurityEventConnectionPoller.getWindow(
        makeConnection(),
        {
          type: "backfill",
          startTime: new Date(NOW.getTime() - MAX_RANGE_MS).toISOString(),
          endTime: NOW.toISOString(),
        },
        NOW,
      );
    }).not.toThrow();
  });
});

describe("SecurityEventConnectionPoller.executeConnection - validation", () => {
  test.each<[string, (connection: SecurityEventConnection) => void]>([
    [
      "id",
      (connection: SecurityEventConnection): void => {
        delete connection._id;
      },
    ],
    [
      "projectId",
      (connection: SecurityEventConnection): void => {
        delete connection.projectId;
      },
    ],
    [
      "provider",
      (connection: SecurityEventConnection): void => {
        delete connection.provider;
      },
    ],
  ])(
    "refuses a connection missing its %s before touching the lock",
    async (
      _field: string,
      strip: (connection: SecurityEventConnection) => void,
    ) => {
      const fake: FakeConnector = makeFakeConnector({});
      const connection: SecurityEventConnection = makeConnection();
      strip(connection);

      await expect(
        SecurityEventConnectionPoller.executeConnection(
          connection,
          { type: "poll" },
          overridesFor(fake),
        ),
      ).rejects.toThrow("missing id, projectId or provider");
      expect(Semaphore.lock).not.toHaveBeenCalled();
      expect(fake.fetchCalls).toHaveLength(0);
    },
  );

  test("a provider outside the catalog is refused and the lock is released", async () => {
    const fake: FakeConnector = makeFakeConnector({});

    await expect(
      SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          provider: "not-a-provider" as SecurityEventConnectorProvider,
        }),
        { type: "poll" },
        overridesFor(fake),
      ),
    ).rejects.toThrow("unsupported provider");
    expect(Semaphore.lock).toHaveBeenCalledTimes(1);
    expect(Semaphore.release).toHaveBeenCalledTimes(1);
    expect(SecurityEventConnectionService.updateOneById).not.toHaveBeenCalled();
  });
});

describe("SecurityEventConnectionPoller.executeConnection - source lock", () => {
  test.each(["poll", "backfill"])(
    "a %s run holds the project:provider source lock and releases it",
    async (type: string) => {
      const fake: FakeConnector = makeFakeConnector({});
      const options: SecurityEventConnectionRunOptions =
        type === "backfill"
          ? {
              type: "backfill",
              startTime: new Date(Date.now() - 60 * MINUTE_MS).toISOString(),
              endTime: new Date(Date.now() - 30 * MINUTE_MS).toISOString(),
            }
          : { type: "poll" };

      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        options,
        overridesFor(fake),
      );

      expect(Semaphore.lock).toHaveBeenCalledTimes(1);
      expect(Semaphore.lock).toHaveBeenCalledWith({
        namespace: SECURITY_EVENT_SOURCE_LOCK_NAMESPACE,
        key: `${PROJECT_ID.toString()}:${PROVIDER}`,
        lockTimeout: 30000,
        acquireTimeout: 10000,
        retryInterval: 100,
      });
      expect(Semaphore.release).toHaveBeenCalledTimes(1);
      expect(fake.fetchCalls).toHaveLength(1);
    },
  );

  test.each(["test", "preview"])(
    "a %s run never takes the source lock, so it cannot wait behind an import",
    async (type: string) => {
      const fake: FakeConnector = makeFakeConnector({});
      const options: SecurityEventConnectionRunOptions =
        type === "preview"
          ? {
              type: "preview",
              startTime: new Date(Date.now() - 60 * MINUTE_MS).toISOString(),
              endTime: new Date(Date.now() - 30 * MINUTE_MS).toISOString(),
            }
          : { type: "test" };

      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        options,
        overridesFor(fake),
      );

      expect(Semaphore.lock).not.toHaveBeenCalled();
      expect(Semaphore.release).not.toHaveBeenCalled();
    },
  );

  test("a lock timeout becomes a readable 'still running' error and touches nothing", async () => {
    getJestSpyOn(Semaphore, "lock").mockRejectedValue(
      new SemaphoreLockTimeoutError("acquire timed out") as never,
    );
    const fake: FakeConnector = makeFakeConnector({});

    const promise: Promise<SecurityEventConnectionRunResult> =
      SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    await expect(promise).rejects.toBeInstanceOf(BadDataException);
    await expect(promise).rejects.toThrow(
      /^Another poll or import for this source is still running/,
    );
    expect(fake.fetchCalls).toHaveLength(0);
    expect(Semaphore.release).not.toHaveBeenCalled();
    // lastError is left alone: contention is not a broken connection.
    expect(SecurityEventConnectionService.updateOneById).not.toHaveBeenCalled();
  });

  test("any other lock failure propagates as is", async () => {
    getJestSpyOn(Semaphore, "lock").mockRejectedValue(
      new Error("Redis unavailable") as never,
    );
    const fake: FakeConnector = makeFakeConnector({});

    await expect(
      SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      ),
    ).rejects.toThrow("Redis unavailable");
    expect(fake.fetchCalls).toHaveLength(0);
  });

  test("a release failure is logged and does not fail the run", async () => {
    getJestSpyOn(Semaphore, "release").mockRejectedValue(
      new Error("lock already expired") as never,
    );
    const fake: FakeConnector = makeFakeConnector({});

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("empty");
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("could not release source lock"),
    );
  });

  test("without overrides the connection is re-read under the lock, scoped to its project", async () => {
    // The caller's snapshot says 5; the row as saved now says 15.
    const reloaded: SecurityEventConnection = makeConnection({
      pollIntervalInMinutes: 15,
    });
    getJestSpyOn(
      SecurityEventConnectionService,
      "findOneById",
    ).mockResolvedValue(reloaded as never);
    const fake: FakeConnector = makeFakeConnector({});
    (
      SecurityEventConnectorRegistry.getConnector as unknown as jest.Mock
    ).mockReturnValue(fake.connector);

    await SecurityEventConnectionPoller.executeConnection(makeConnection(), {
      type: "poll",
    });

    expect(SecurityEventConnectionService.findOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        id: CONNECTION_ID,
        /*
         * Review finding F1: the adaptive chunk lives in lastPollResult, so
         * the in-lock reload must select it or every poll restarts at a day.
         */
        select: expect.objectContaining({
          secrets: true,
          cursor: true,
          lastPollResult: true,
          /*
           * The connector is told the saved interval (Google SecOps measures
           * late-created detections against it), so it must be reloaded too.
           */
          pollIntervalInMinutes: true,
        }),
        props: { isRoot: true },
      }),
    );
    expect(SecurityEventConnectorRegistry.getConnector).toHaveBeenCalledWith(
      PROVIDER,
    );
    expect(
      SecurityEventConnectionService.getConnectorSettings,
    ).toHaveBeenCalledWith(reloaded);
    expect(fake.fetchCalls).toHaveLength(1);
    // The reloaded row's interval, not the caller's stale snapshot.
    expect(fake.fetchCalls[0]!.options.pollIntervalInMinutes).toBe(15);
  });

  test.each<[string, SecurityEventConnection | null]>([
    ["deleted", null],
    [
      "moved to another project",
      makeConnection({
        projectId: new ObjectID("55555555-5555-4555-8555-555555555555"),
      }),
    ],
  ])(
    "a connection %s while waiting for the lock is refused",
    async (_label: string, reloaded: SecurityEventConnection | null) => {
      getJestSpyOn(
        SecurityEventConnectionService,
        "findOneById",
      ).mockResolvedValue(reloaded as never);

      await expect(
        SecurityEventConnectionPoller.executeConnection(makeConnection(), {
          type: "poll",
        }),
      ).rejects.toThrow("no longer exists in this project");
      expect(Semaphore.release).toHaveBeenCalledTimes(1);
    },
  );
});

describe("SecurityEventConnectionPoller.executeConnection - poll", () => {
  test("a complete poll imports the events, advances the cursor to the window end and stamps every timestamp", async () => {
    const eventTime: Date = new Date(Date.now() - 10 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([
        makeEvent("evt-1", eventTime),
        makeEvent("evt-2", new Date(eventTime.getTime() + MINUTE_MS)),
      ]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll", runId: "run-1" },
        overridesFor(fake),
      );

    expect(result.status).toBe("success");
    expect(result.type).toBe("poll");
    expect(result.provider).toBe(PROVIDER);
    expect(result.runId).toBe("run-1");
    expect(result.complete).toBe(true);
    expect(result.fetchedCount).toBe(2);
    expect(result.ingestedCount).toBe(2);
    expect(result.duplicateCount).toBe(0);
    expect(result.requestCount).toBe(1);
    expect(result.error).toBeUndefined();
    expect(result.eventTimeStart).toBe(eventTime.toISOString());
    expect(result.eventTimeEnd).toBe(
      new Date(eventTime.getTime() + MINUTE_MS).toISOString(),
    );
    expect(
      result.checks.map((item: SecurityConnectorCheck): string => {
        return `${item.key}:${item.status}`;
      }),
    ).toEqual(["configuration:pass", "read:pass", "import:pass"]);
    expect(findCheck(result, "import").message).toBe(
      "2 imported; 0 already imported.",
    );

    expect(SecurityEventConnectionService.updateOneById).toHaveBeenCalledTimes(
      1,
    );
    const written: ConnectionUpdateCall = updateCall();
    expect(written.id.toString()).toBe(CONNECTION_ID.toString());
    expect(written.data["cursor"]).toBe(result.windowEnd);
    expect(written.data["lastError"]).toBeNull();
    expect(written.data["lastPolledAt"]).toEqual(new Date(result.completedAt));
    expect(written.data["lastSuccessfulPollAt"]).toEqual(
      new Date(result.completedAt),
    );
    expect(written.data["lastEventIngestedAt"]).toEqual(
      new Date(result.completedAt),
    );
    expect(written.data["lastPollResult"]).toBe(result);
    // A complete first poll read its whole day, so the next chunk stays a day.
    expect(result.chunkMinutes).toBe(MAX_CHUNK_MINUTES);
    expect(result.nextChunkMinutes).toBe(MAX_CHUNK_MINUTES);
    expect(result.forcedAdvance).toBeUndefined();
    expect(result.overlapFloor).toBeUndefined();
  });

  test("fetch is asked for the poll window with every bound and the poll timeout", async () => {
    const fake: FakeConnector = makeFakeConnector({});
    const cursor: Date = new Date(Date.now() - 5 * MINUTE_MS);

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection({ cursor: cursor.toISOString() }),
      { type: "poll" },
      overridesFor(fake),
    );

    expect(fake.validateCalls).toEqual([SETTINGS]);
    expect(fake.fetchCalls).toHaveLength(1);
    const call: FakeConnector["fetchCalls"][number] = fake.fetchCalls[0]!;
    expect(call.settings).toBe(SETTINGS);
    expect(call.window.startTime.toISOString()).toBe(
      new Date(cursor.getTime() - OVERLAP_MINUTES * MINUTE_MS).toISOString(),
    );
    expect(call.window.endTime.getTime()).toBeGreaterThan(cursor.getTime());
    expect(call.options).toEqual({
      maxRequests: MAX_FETCH_REQUESTS,
      maxEvents: MAX_EVENTS_PER_RUN,
      requestTimeoutInMs: POLL_REQUEST_TIMEOUT_IN_MS,
      sampleLimit: MAX_DIAGNOSTIC_SAMPLES,
      purpose: "poll",
      pollIntervalInMinutes: 5,
    });
    // No connector budget, so no wall clock is imposed.
    expect(call.options).not.toHaveProperty("maxDurationMs");
  });

  test("a poll that reads nothing is 'empty', writes nothing to storage and still advances the cursor", async () => {
    const fake: FakeConnector = makeFakeConnector({});

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("empty");
    expect(result.complete).toBe(true);
    expect(SecurityEventDedupe.findExistingEventUids).not.toHaveBeenCalled();
    expect(OTelIngestService.telemetryServiceFromName).not.toHaveBeenCalled();
    expect(SecurityEventService.insertJsonRows).not.toHaveBeenCalled();
    expect(findCheck(result, "import").message).toBe(
      "0 imported; 0 already imported.",
    );

    const written: ConnectionUpdateCall = updateCall();
    expect(written.data["cursor"]).toBe(result.windowEnd);
    expect(written.data["lastSuccessfulPollAt"]).toBeInstanceOf(Date);
    expect(written.data["lastEventIngestedAt"]).toBeUndefined();
    expect(written.data["lastError"]).toBeNull();
  });

  test("an incomplete fetch that cannot resume holds the cursor, halves the next chunk, records the warnings and is 'partial'", async () => {
    // Review finding F1: holding alone re-read the same window forever; the next window must be narrower.
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")], {
        complete: false,
        requestCount: MAX_FETCH_REQUESTS,
        warnings: ["Stopped after 20 requests; the window was not fully read."],
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 90 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("partial");
    expect(result.complete).toBe(false);
    expect(result.ingestedCount).toBe(1);
    expect(result.chunkMinutes).toBe(90);
    expect(result.nextChunkMinutes).toBe(45);
    expect(result.forcedAdvance).toBeUndefined();
    expect(result.warnings).toEqual([
      "Catching up from the saved cursor in 90 minute windows. Later records will be fetched by subsequent polls.",
      "Stopped after 20 requests; the window was not fully read.",
      "This window holds more records than one poll can read; the next poll reads a 45 minute window from the same starting point.",
    ]);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("the next poll reads a 45 minute window"),
    );

    const written: ConnectionUpdateCall = updateCall();
    // The cursor key is absent, so the stored cursor stays where it was.
    expect("cursor" in written.data).toBe(false);
    expect(written.data["lastSuccessfulPollAt"]).toBeUndefined();
    expect(written.data["lastEventIngestedAt"]).toBeInstanceOf(Date);
    expect(written.data["lastError"]).toBe(result.warnings.join(" "));
    expect(written.data["lastPolledAt"]).toBeInstanceOf(Date);
    expect(
      (written.data["lastPollResult"] as JSONObject)["nextChunkMinutes"],
    ).toBe(45);
  });

  test("an incomplete fetch with no warning text still explains what the next poll does", async () => {
    // Review finding F1: the old fallback promised a retry of "the same window", which is what pinned polling.
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([], { complete: false }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS).toISOString(),
          lastPollResult: { nextChunkMinutes: 10 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.nextChunkMinutes).toBe(5);
    expect(updateCall().data["lastError"]).toBe(
      "Catching up from the saved cursor in 10 minute windows. Later records will be fetched by subsequent polls. This window holds more records than one poll can read; the next poll reads a 5 minute window from the same starting point.",
    );
  });

  test("an incomplete first poll anchors the cursor one overlap into the window and halves the day", async () => {
    // Review finding F1: the anchor makes the next window start at the same instant, and the halved chunk makes it shorter.
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")], { complete: false }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("partial");
    expect(result.chunkMinutes).toBe(MAX_CHUNK_MINUTES);
    expect(result.nextChunkMinutes).toBe(MAX_CHUNK_MINUTES / 2);
    const written: ConnectionUpdateCall = updateCall();
    const anchor: string = new Date(
      new Date(result.windowStart).getTime() + OVERLAP_MINUTES * MINUTE_MS,
    ).toISOString();
    expect(written.data["cursor"]).toBe(anchor);
    expect(written.data["lastSuccessfulPollAt"]).toBeUndefined();

    // The next poll starts where this one did and reads half a day past the anchor.
    const next: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      SecurityEventConnectionPoller.getWindow(
        makeConnection({
          cursor: anchor,
          lastPollResult: JSON.parse(JSON.stringify(result)) as JSONObject,
        }),
        { type: "poll" },
        new Date(new Date(result.windowEnd).getTime() + 5 * MINUTE_MS),
      );
    expect(next.startTime.toISOString()).toBe(result.windowStart);
    expect(next.endTime.getTime()).toBe(
      new Date(anchor).getTime() + (MAX_CHUNK_MINUTES / 2) * MINUTE_MS,
    );
  });

  test("a complete poll doubles the chunk it used, capped at a day", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);

    for (const [used, expected] of [
      [45, 90],
      [720, MAX_CHUNK_MINUTES],
      [MAX_CHUNK_MINUTES, MAX_CHUNK_MINUTES],
    ] as Array<[number, number]>) {
      const fake: FakeConnector = makeFakeConnector({});
      const result: SecurityEventConnectionRunResult =
        await SecurityEventConnectionPoller.executeConnection(
          makeConnection({
            cursor: cursor.toISOString(),
            lastPollResult: { nextChunkMinutes: used },
          }),
          { type: "poll" },
          overridesFor(fake),
        );

      expect({ used, chunk: result.chunkMinutes }).toEqual({
        used,
        chunk: used,
      });
      expect({ used, next: result.nextChunkMinutes }).toEqual({
        used,
        next: expected,
      });
      expect(result.windowEnd).toBe(
        new Date(cursor.getTime() + used * MINUTE_MS).toISOString(),
      );
    }
  });

  test("a poll that stops on a bound after real progress resumes from resumeAfter and keeps the chunk", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const resumeAfter: Date = new Date(cursor.getTime() + 20 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1", resumeAfter)], {
        complete: false,
        resumeAfter,
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 60 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("partial");
    expect(result.chunkMinutes).toBe(60);
    expect(result.nextChunkMinutes).toBe(60);
    expect(result.forcedAdvance).toBeUndefined();
    expect(result.warnings).toContain(
      `This poll stopped before the end of its window after reading records created up to ${resumeAfter.toISOString()}; the next poll resumes from there.`,
    );
    const written: ConnectionUpdateCall = updateCall();
    expect(written.data["cursor"]).toBe(resumeAfter.toISOString());
    expect(written.data["lastSuccessfulPollAt"]).toBeUndefined();
    expect(written.data["lastError"]).toContain(resumeAfter.toISOString());
  });

  test.each<[string, (cursor: Date, windowEnd: Date) => Date]>([
    [
      "inside the overlap",
      (cursor: Date): Date => {
        return new Date(cursor.getTime() - 5 * MINUTE_MS);
      },
    ],
    [
      "exactly on the previous cursor",
      (cursor: Date): Date => {
        return cursor;
      },
    ],
    [
      "after the window end",
      (_cursor: Date, windowEnd: Date): Date => {
        return new Date(windowEnd.getTime() + MINUTE_MS);
      },
    ],
    [
      "that is not a valid date",
      (): Date => {
        return new Date("not a date");
      },
    ],
  ])(
    "a resumeAfter %s is not progress: the cursor holds and the chunk halves",
    async (_label: string, pick: (cursor: Date, windowEnd: Date) => Date) => {
      const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
      const windowEnd: Date = new Date(cursor.getTime() + 60 * MINUTE_MS);
      const fake: FakeConnector = makeFakeConnector({
        fetch: makeFetchResult([], {
          complete: false,
          resumeAfter: pick(cursor, windowEnd),
        }),
      });

      const result: SecurityEventConnectionRunResult =
        await SecurityEventConnectionPoller.executeConnection(
          makeConnection({
            cursor: cursor.toISOString(),
            lastPollResult: { nextChunkMinutes: 60 },
          }),
          { type: "poll" },
          overridesFor(fake),
        );

      expect(result.windowEnd).toBe(windowEnd.toISOString());
      expect(result.nextChunkMinutes).toBe(30);
      expect("cursor" in updateCall().data).toBe(false);
    },
  );

  test("a one-minute window that still cannot be read is skipped past with a loud lastError and an overlap floor", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const windowEnd: Date = new Date(cursor.getTime() + MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1", cursor)], {
        complete: false,
        warnings: ["Stopped after 20 requests; the window was not fully read."],
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: MIN_CHUNK_MINUTES },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    const forcedMessage: string = `More records were created in the one minute from ${cursor.toISOString()} to ${windowEnd.toISOString()} than one poll can read. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to recover what one run can read.`;
    expect(result.status).toBe("partial");
    expect(result.complete).toBe(false);
    expect(result.forcedAdvance).toBe(true);
    expect(result.chunkMinutes).toBe(MIN_CHUNK_MINUTES);
    expect(result.nextChunkMinutes).toBe(MIN_CHUNK_MINUTES);
    expect(result.overlapFloor).toBe(windowEnd.toISOString());
    expect(result.warnings[0]).toBe(forcedMessage);

    const written: ConnectionUpdateCall = updateCall();
    expect(written.data["cursor"]).toBe(windowEnd.toISOString());
    expect(String(written.data["lastError"]).startsWith(forcedMessage)).toBe(
      true,
    );
    expect(written.data["lastSuccessfulPollAt"]).toBeUndefined();
  });

  test("a window after a forced advance starts at the overlap floor until the overlap no longer reaches it", () => {
    const floor: Date = new Date("2026-09-10T08:00:00.000Z");
    const now: Date = new Date("2026-09-10T12:00:00.000Z");
    const windowFor: (
      cursor: Date,
      overlapFloor: string | undefined,
    ) => ReturnType<typeof SecurityEventConnectionPoller.getWindow> = (
      cursor: Date,
      overlapFloor: string | undefined,
    ): ReturnType<typeof SecurityEventConnectionPoller.getWindow> => {
      return SecurityEventConnectionPoller.getWindow(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: {
            nextChunkMinutes: 2,
            ...(overlapFloor ? { overlapFloor } : {}),
          },
        }),
        { type: "poll" },
        now,
      );
    };

    // Right after the forced advance the cursor is the floor: no overlap at all.
    const atFloor: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      windowFor(floor, floor.toISOString());
    expect(atFloor.startTime.toISOString()).toBe(floor.toISOString());
    expect(atFloor.overlapFloor?.toISOString()).toBe(floor.toISOString());

    // A minute short of the overlap past the floor: part is still re-read.
    const inside: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      windowFor(
        new Date(floor.getTime() + (OVERLAP_MINUTES - 1) * MINUTE_MS),
        floor.toISOString(),
      );
    expect(inside.startTime.toISOString()).toBe(floor.toISOString());
    expect(inside.overlapFloor?.toISOString()).toBe(floor.toISOString());

    // Once cursor - overlap reaches the floor it no longer clamps and is dropped.
    const reached: ReturnType<typeof SecurityEventConnectionPoller.getWindow> =
      windowFor(
        new Date(floor.getTime() + OVERLAP_MINUTES * MINUTE_MS),
        floor.toISOString(),
      );
    expect(reached.startTime.toISOString()).toBe(floor.toISOString());
    expect(reached.overlapFloor).toBeUndefined();

    // A floor later than the cursor, or unreadable, is ignored.
    for (const bad of [
      new Date(floor.getTime() + 60 * MINUTE_MS).toISOString(),
      "not a date",
    ]) {
      const ignored: ReturnType<
        typeof SecurityEventConnectionPoller.getWindow
      > = windowFor(floor, bad);
      expect(ignored.startTime.toISOString()).toBe(
        new Date(floor.getTime() - OVERLAP_MINUTES * MINUTE_MS).toISOString(),
      );
      expect(ignored.overlapFloor).toBeUndefined();
    }
  });

  test("a poll clamped by the overlap floor resumes past the cursor even though the window starts later, and floors the next poll at the resume point", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const floor: Date = new Date(cursor.getTime() - 5 * MINUTE_MS);
    const resumeAfter: Date = new Date(cursor.getTime() + 2 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([], { complete: false, resumeAfter }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: {
            nextChunkMinutes: 10,
            overlapFloor: floor.toISOString(),
          },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(fake.fetchCalls[0]!.window.startTime.toISOString()).toBe(
      floor.toISOString(),
    );
    /*
     * A resume floors the next poll at the resume point itself: during a
     * backlog the overlap would only re-read what this poll just read.
     */
    expect(result.overlapFloor).toBe(resumeAfter.toISOString());
    /*
     * resumeAfter is 2 minutes past the cursor but earlier than window
     * start + overlap (10 minutes past it): it is still real progress.
     */
    expect(updateCall().data["cursor"]).toBe(resumeAfter.toISOString());
    // A resumed poll keeps the chunk it was given, not the stretch it read.
    expect(result.nextChunkMinutes).toBe(10);
  });

  test("a caught-up complete poll never shrinks the chunk it was given", async () => {
    // Given a full day but only 5 minutes of new ground up to now.
    const cursor: Date = new Date(Date.now() - 5 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([], { complete: true }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 1440 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.chunkMinutes).toBeLessThanOrEqual(6);
    expect(result.nextChunkMinutes).toBe(1440);
  });

  test("a complete poll after narrowing doubles back from the stretch it read", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([], { complete: true }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 90 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.chunkMinutes).toBe(90);
    expect(result.nextChunkMinutes).toBe(180);
  });

  test("a caught-up failed poll keeps the chunk it was given", async () => {
    const cursor: Date = new Date(Date.now() - 5 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: new Error("Okta System Log events request failed (HTTP 500)"),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 1440 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.nextChunkMinutes).toBe(1440);
  });

  test("a request that timed out on a wide window narrows the next one instead of retrying it forever", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: new Error(
        "Splunk Enterprise Security search did not complete: timeout of 60000ms exceeded",
      ),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 1440 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.nextChunkMinutes).toBe(720);
    expect(
      result.warnings.some((warning: string): boolean => {
        return warning.includes("did not answer in time");
      }),
    ).toBe(true);
    // The cursor is held: nothing in the window was read.
    expect(updateCall().data["cursor"]).toBeUndefined();
  });

  /*
   * What a timed-out request of the Splunk, Elastic Security, Okta, Defender
   * XDR and Falcon clients really says: the shared data source fetch words
   * axios's timeout "Timeout Error." (RequestTimeoutMessage.test.ts drives
   * each client through it). The pattern once knew only axios's own words,
   * so these windows were retried whole on every poll.
   */
  test("a request the shared data source fetch timed out narrows the next window too", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: new Error(
        "Splunk Enterprise Security search export did not complete: Could not reach data source: Timeout Error.",
      ),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 1440 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.nextChunkMinutes).toBe(720);
    expect(result.warnings).toContain(
      "The source did not answer in time for this window; the next poll reads a 720 minute window from the same starting point.",
    );
    expect(updateCall().data["cursor"]).toBeUndefined();
  });

  test("a request refused with an error status keeps the window: only a timeout narrows it", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: new Error(
        "Splunk Enterprise Security search export did not complete: Could not reach data source: Connection Refused.",
      ),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 1440 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.nextChunkMinutes).toBe(1440);
    expect(
      result.warnings.some((warning: string): boolean => {
        return warning.includes("did not answer in time");
      }),
    ).toBe(false);
  });

  /*
   * The check for records imported before reads the window's span of
   * stored events (#12238). One that ran out of time held the window and
   * its chunk, so the same window failed the same way on every poll and
   * the source stopped importing for good. It narrows the window instead,
   * as a source that did not answer in time does.
   */
  test("a duplicate check that timed out narrows the next window instead of failing the same one forever", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    getJestSpyOn(
      SecurityEventDedupe,
      "findExistingEventUids",
    ).mockRejectedValue(
      new SecurityEventDedupeTimeoutError(
        "Checking which of these records are already stored timed out.",
      ) as never,
    );
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1", cursor)]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 1440 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.nextChunkMinutes).toBe(720);
    expect(result.warnings).toContain(
      "Checking which records were imported before did not finish in time for this window; the next poll reads a 720 minute window from the same starting point.",
    );
    expect(insertedRows).toHaveLength(0);
    // Nothing was imported, so the window starts at the same place.
    expect(updateCall().data["cursor"]).toBeUndefined();
  });

  /*
   * The same through the real check: ClickHouse stopping a read at its time
   * limit said "This query took longer than 30 seconds...", which the
   * poller did not know as a timeout - the window and its chunk were held.
   */
  test("a duplicate check ClickHouse stopped at its time limit narrows the next window too", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    getJestSpyOn(SecurityEventDedupe, "findExistingEventUids").mockRestore();
    getJestSpyOn(SecurityEventService, "executeQuery").mockRejectedValue(
      new QueryTimeoutException(
        "This query took longer than 30 seconds and was stopped before it finished. Try a shorter time range or more specific filters.",
      ) as never,
    );
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1", cursor)]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 1440 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(SecurityEventService.executeQuery).toHaveBeenCalledTimes(1);
    expect(result.status).toBe("failed");
    expect(result.error).toMatch(/timed out/);
    expect(result.nextChunkMinutes).toBe(720);
    expect(insertedRows).toHaveLength(0);
    expect(updateCall().data["cursor"]).toBeUndefined();
  });

  test("a duplicate check that failed some other way keeps the window: only a timeout narrows it", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    getJestSpyOn(
      SecurityEventDedupe,
      "findExistingEventUids",
    ).mockRejectedValue(new Error("Replica unavailable") as never);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1", cursor)]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 1440 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.nextChunkMinutes).toBe(1440);
  });

  test("a failed fetch records a redacted error, a failure check named after the phase, and holds a usable cursor and its chunk", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: new Error(
        `Okta system log read failed (HTTP 401): client_secret=${SECRET_VALUE} rejected`,
      ),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: cursor.toISOString() }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.complete).toBe(false);
    expect(result.error).toContain("Okta system log read failed (HTTP 401)");
    expect(result.error).not.toContain(SECRET_VALUE);
    expect(result.error).toContain("[REDACTED]");

    // Review finding F1: a failure is not a volume signal, so the chunk is unchanged.
    expect(result.chunkMinutes).toBe(MAX_CHUNK_MINUTES);
    expect(result.nextChunkMinutes).toBe(MAX_CHUNK_MINUTES);
    expect(result.forcedAdvance).toBeUndefined();

    const failure: SecurityConnectorCheck = findCheck(result, "failure");
    expect(failure.status).toBe("fail");
    expect(failure.name).toBe(
      `Read ${DEFINITION.importedRecordName}s from ${DEFINITION.title}`,
    );
    expect(failure.message).toBe(result.error);
    expect(JSON.stringify(result)).not.toContain(SECRET_VALUE);

    expect(SecurityEventService.insertJsonRows).not.toHaveBeenCalled();
    const written: ConnectionUpdateCall = updateCall();
    expect("cursor" in written.data).toBe(false);
    expect(written.data["lastError"]).toBe(result.error);
    expect(written.data["lastSuccessfulPollAt"]).toBeUndefined();
    expect(written.data["lastPolledAt"]).toBeInstanceOf(Date);
  });

  test("a failed first poll still anchors a cursor so the next poll does not restart from a day ago", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: new Error("Okta system log read failed (HTTP 503): unavailable"),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(updateCall().data["cursor"]).toBe(
      new Date(
        new Date(result.windowStart).getTime() + OVERLAP_MINUTES * MINUTE_MS,
      ).toISOString(),
    );
  });

  test("a failed poll keeps a narrowed chunk and carries the overlap floor unchanged", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const floor: Date = new Date(cursor.getTime() - MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: new Error("Okta system log read failed (HTTP 503): unavailable"),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: {
            nextChunkMinutes: 22,
            overlapFloor: floor.toISOString(),
          },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.chunkMinutes).toBe(22);
    expect(result.nextChunkMinutes).toBe(22);
    expect(result.overlapFloor).toBe(floor.toISOString());
    expect("cursor" in updateCall().data).toBe(false);
  });

  test("an unreadable saved cursor is replaced by an anchored one after a failed poll", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: new Error("boom"),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: "garbage" }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(
      result.warnings.some((warning: string): boolean => {
        return warning.includes("unreadable");
      }),
    ).toBe(true);
    expect(typeof updateCall().data["cursor"]).toBe("string");
  });

  test("a validateSettings failure fails the run in the configuration phase without fetching", async () => {
    const fake: FakeConnector = makeFakeConnector({
      validate: new BadDataException("Okta organization URL must use https."),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.error).toBe("Okta organization URL must use https.");
    expect(result.checks).toHaveLength(1);
    expect(result.checks[0]!.key).toBe("failure");
    expect(result.checks[0]!.name).toBe("Validate configuration");
    expect(fake.fetchCalls).toHaveLength(0);
    expect(updateCall().data["lastError"]).toBe(
      "Okta organization URL must use https.",
    );
  });

  test("rejected records warn but do not hold the cursor", async () => {
    const cursor: Date = new Date(Date.now() - 5 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")], {
        fetchedCount: 4,
        rejectedCount: 3,
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: cursor.toISOString() }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("success");
    expect(result.complete).toBe(true);
    expect(result.rejectedCount).toBe(3);
    expect(result.ingestedCount).toBe(1);
    expect(result.warnings).toContain(
      `3 returned records were discarded because they do not look like ${DEFINITION.title} ${DEFINITION.importedRecordName}s.`,
    );

    const read: SecurityConnectorCheck = findCheck(result, "read");
    expect(read.status).toBe("warn");
    expect(read.message).toBe(
      `1 ${DEFINITION.importedRecordName}s recognized; 3 rejected; 0 failed; 1 request.`,
    );

    const written: ConnectionUpdateCall = updateCall();
    expect(written.data["cursor"]).toBe(result.windowEnd);
    expect(written.data["lastSuccessfulPollAt"]).toBeInstanceOf(Date);
    expect(written.data["lastError"]).toBeNull();
  });

  test("normalization failures hold the cursor for retry, narrow the next window and fail the read check", async () => {
    /*
     * Review finding F1: holding alone would pin polling behind a record
     * that never normalizes; the window now narrows around it instead.
     */
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")], {
        fetchedCount: 3,
        failedCount: 2,
        requestCount: 2,
        // A complete fetch has nothing to resume from, even if a connector says so.
        resumeAfter: new Date(cursor.getTime() + 30 * MINUTE_MS),
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: 60 },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("partial");
    expect(result.complete).toBe(false);
    expect(result.failedCount).toBe(2);
    // The recognizable record is still imported; only the cursor holds.
    expect(result.ingestedCount).toBe(1);
    expect(result.nextChunkMinutes).toBe(30);
    expect(result.warnings).toContain(
      "2 records could not be normalized and were not imported.",
    );
    expect(result.warnings).toContain(
      "Some records in this window could not be normalized; the next poll reads a 30 minute window from the same starting point to retry them.",
    );

    const read: SecurityConnectorCheck = findCheck(result, "read");
    expect(read.status).toBe("fail");
    expect(read.message).toBe(
      `1 ${DEFINITION.importedRecordName}s recognized; 0 rejected; 2 failed; 2 requests.`,
    );

    const written: ConnectionUpdateCall = updateCall();
    expect("cursor" in written.data).toBe(false);
    expect(written.data["lastSuccessfulPollAt"]).toBeUndefined();
    expect(written.data["lastError"]).toContain("could not be normalized");
  });

  test("a one-minute window whose records still fail to normalize is skipped past, naming the failures", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const windowEnd: Date = new Date(cursor.getTime() + MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([], { fetchedCount: 4, failedCount: 4 }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: cursor.toISOString(),
          lastPollResult: { nextChunkMinutes: MIN_CHUNK_MINUTES },
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.forcedAdvance).toBe(true);
    expect(result.warnings[0]).toBe(
      `4 records created in the one minute from ${cursor.toISOString()} to ${windowEnd.toISOString()} could not be normalized. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to retry them.`,
    );
    const written: ConnectionUpdateCall = updateCall();
    expect(written.data["cursor"]).toBe(windowEnd.toISOString());
    expect(String(written.data["lastError"])).toContain(
      "could not be normalized. Polling moved past this minute",
    );
  });

  test("diagnostic samples are capped and warnings from the connector are kept", async () => {
    const events: Array<NormalizedSecurityEvent> = [];
    for (let index: number = 0; index < MAX_DIAGNOSTIC_SAMPLES + 5; index++) {
      events.push(makeEvent(`evt-${index}`));
    }
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult(events, {
        warnings: ["Some records were truncated by the source."],
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.samples).toHaveLength(MAX_DIAGNOSTIC_SAMPLES);
    expect(result.warnings).toEqual([
      "Some records were truncated by the source.",
    ]);
    expect(result.ingestedCount).toBe(MAX_DIAGNOSTIC_SAMPLES + 5);
  });
});

describe("SecurityEventConnectionPoller.executeConnection - ingest", () => {
  test("rows carry the catalog vendor/product, the connection attributes and the project", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")]),
    });

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection(),
      { type: "poll" },
      overridesFor(fake),
    );

    expect(insertedRows).toHaveLength(1);
    const row: JSONObject = insertedRows[0]!;
    expect(row["vendorName"]).toBe(DEFINITION.vendorName);
    expect(row["productName"]).toBe(DEFINITION.productName);
    expect(row["projectId"]).toBe(PROJECT_ID.toString());
    expect(row["eventUid"]).toBe("evt-1");
    expect(row["classUid"]).toBe(3002);

    const attributes: JSONObject = row["attributes"] as JSONObject;
    expect(attributes["oneuptime.security_connection.id"]).toBe(
      CONNECTION_ID.toString(),
    );
    expect(attributes["oneuptime.security_connection.provider"]).toBe(PROVIDER);
    expect(attributes["okta.eventType"]).toBe("user.session.start");
    expect(JSON.stringify(row)).not.toContain(SECRET_VALUE);
  });

  test("the insert asks ClickHouse for a synchronous, replicated acknowledgement", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")]),
    });

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection(),
      { type: "poll" },
      overridesFor(fake),
    );

    expect(SecurityEventService.insertJsonRows).toHaveBeenCalledTimes(1);
    expect(insertOptions).toEqual([
      { clickhouseSettings: { async_insert: 0, insert_distributed_sync: 1 } },
    ]);
  });

  test("the telemetry service is resolved by product name and events are enriched before insert", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")]),
    });

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection(),
      { type: "poll" },
      overridesFor(fake),
    );

    expect(OTelIngestService.telemetryServiceFromName).toHaveBeenCalledWith({
      serviceName: DEFINITION.productName,
      projectId: PROJECT_ID,
    });
    expect(ThreatIntelEnricher.enrichNormalizedEvents).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      events: [expect.objectContaining({ eventUid: "evt-1" })],
    });
  });

  test("dedupes against storage by vendor/product and within the batch", async () => {
    existingUids = new Set(["evt-stored"]);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([
        makeEvent("evt-stored"),
        makeEvent("evt-new"),
        makeEvent("evt-new"),
        makeEvent("evt-other"),
      ]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(dedupeCalls).toHaveLength(1);
    expect(dedupeCalls[0]).toEqual({
      projectId: PROJECT_ID,
      vendorName: DEFINITION.vendorName,
      productName: DEFINITION.productName,
      // The in-batch duplicate is removed before the lookup.
      ids: ["evt-stored", "evt-new", "evt-other"],
      // Each looked for around its own time (#12238).
      storedBetween: expect.any(Map),
    });
    expect(result.duplicateCount).toBe(2);
    expect(result.ingestedCount).toBe(2);
    expect(
      insertedRows.map((row: JSONObject): string => {
        return row["eventUid"] as string;
      }),
    ).toEqual(["evt-new", "evt-other"]);
    expect(findCheck(result, "import").message).toBe(
      "2 imported; 2 already imported.",
    );
  });

  test("a batch that is entirely duplicates writes nothing and does not stamp lastEventIngestedAt", async () => {
    existingUids = new Set(["evt-1", "evt-2"]);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1"), makeEvent("evt-2")]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("success");
    expect(result.ingestedCount).toBe(0);
    expect(result.duplicateCount).toBe(2);
    expect(result.eventTimeStart).toBeUndefined();
    expect(SecurityEventService.insertJsonRows).not.toHaveBeenCalled();
    expect(OTelIngestService.telemetryServiceFromName).not.toHaveBeenCalled();
    const written: ConnectionUpdateCall = updateCall();
    expect(written.data["cursor"]).toBe(result.windowEnd);
    expect(written.data["lastEventIngestedAt"]).toBeUndefined();
  });

  test("a dedupe lookup failure fails the run in the import phase and holds the cursor", async () => {
    getJestSpyOn(
      SecurityEventDedupe,
      "findExistingEventUids",
    ).mockRejectedValue(
      new Error("Duplicate lookup exceeded its time limit.") as never,
    );
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: new Date(Date.now() - 5 * MINUTE_MS).toISOString(),
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(findCheck(result, "failure").name).toBe("Import records");
    expect(SecurityEventService.insertJsonRows).not.toHaveBeenCalled();
    expect("cursor" in updateCall().data).toBe(false);
  });
});

describe("SecurityEventConnectionPoller.executeConnection - test, preview and backfill", () => {
  test("a test run validates, runs the connector's checks with the poll timeout and never fetches, imports or writes", async () => {
    const fake: FakeConnector = makeFakeConnector({
      checks: [
        check("authentication", "pass"),
        check("read-permission", "pass"),
      ],
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "test" },
        overridesFor(fake),
      );

    expect(result.status).toBe("success");
    expect(result.complete).toBe(true);
    expect(fake.testCalls).toEqual([
      {
        settings: SETTINGS,
        /*
         * A queued test only needs to know whether access works; the slow
         * availability probes belong to the synchronous Test connection.
         */
        options: {
          requestTimeoutInMs: POLL_REQUEST_TIMEOUT_IN_MS,
          skipAvailability: true,
        },
      },
    ]);
    expect(fake.fetchCalls).toHaveLength(0);
    expect(
      result.checks.map((item: SecurityConnectorCheck): string => {
        return item.key;
      }),
    ).toEqual(["configuration", "authentication", "read-permission"]);
    expect(SecurityEventService.insertJsonRows).not.toHaveBeenCalled();
    expect(SecurityEventConnectionService.updateOneById).not.toHaveBeenCalled();
  });

  test("a test run fails when any provider check fails, naming the check", async () => {
    const fake: FakeConnector = makeFakeConnector({
      checks: [
        check("authentication", "pass"),
        check("read-permission", "fail", "HTTP 403 from the API."),
        check("detections-available", "warn"),
      ],
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "test" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.error).toBe("Check read-permission: HTTP 403 from the API.");
    // The provider's checks are kept so the reader sees which one failed.
    expect(
      result.checks.map((item: SecurityConnectorCheck): string => {
        return `${item.key}:${item.status}`;
      }),
    ).toEqual([
      "configuration:pass",
      "authentication:pass",
      "read-permission:fail",
      "detections-available:warn",
      "failure:fail",
    ]);
    expect(findCheck(result, "failure").name).toBe(
      `Check access to ${DEFINITION.title}`,
    );
  });

  test("a preview fetches the requested range but never dedupes, inserts or updates the connection", async () => {
    const startTime: string = new Date(
      Date.now() - 120 * MINUTE_MS,
    ).toISOString();
    const endTime: string = new Date(Date.now() - 60 * MINUTE_MS).toISOString();
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1"), makeEvent("evt-2")]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "preview", startTime, endTime },
        overridesFor(fake),
      );

    expect(result.status).toBe("success");
    expect(result.fetchedCount).toBe(2);
    expect(result.ingestedCount).toBe(0);
    expect(result.windowStart).toBe(startTime);
    expect(result.windowEnd).toBe(endTime);
    expect(fake.fetchCalls[0]!.window.startTime.toISOString()).toBe(startTime);
    expect(fake.fetchCalls[0]!.window.endTime.toISOString()).toBe(endTime);
    expect(
      result.checks.map((item: SecurityConnectorCheck): string => {
        return item.key;
      }),
    ).toEqual(["configuration", "read"]);
    expect(SecurityEventDedupe.findExistingEventUids).not.toHaveBeenCalled();
    expect(SecurityEventService.insertJsonRows).not.toHaveBeenCalled();
    expect(SecurityEventConnectionService.updateOneById).not.toHaveBeenCalled();
    // The adaptive chunk belongs to scheduled polls only.
    expect(result.chunkMinutes).toBeUndefined();
    expect(result.nextChunkMinutes).toBeUndefined();
  });

  test("an empty preview is 'empty'", async () => {
    const fake: FakeConnector = makeFakeConnector({});

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        {
          type: "preview",
          startTime: new Date(Date.now() - 120 * MINUTE_MS).toISOString(),
          endTime: new Date(Date.now() - 60 * MINUTE_MS).toISOString(),
        },
        overridesFor(fake),
      );

    expect(result.status).toBe("empty");
  });

  test("a backfill imports the range and stamps only lastEventIngestedAt, leaving the cursor alone", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: new Date(Date.now() - 5 * MINUTE_MS).toISOString(),
        }),
        {
          type: "backfill",
          startTime: new Date(Date.now() - 120 * MINUTE_MS).toISOString(),
          endTime: new Date(Date.now() - 60 * MINUTE_MS).toISOString(),
        },
        overridesFor(fake),
      );

    expect(result.status).toBe("success");
    expect(result.ingestedCount).toBe(1);
    expect(insertedRows).toHaveLength(1);
    expect(SecurityEventConnectionService.updateOneById).toHaveBeenCalledTimes(
      1,
    );
    const written: ConnectionUpdateCall = updateCall();
    // Neither the cursor nor lastPollResult (which carries the chunk) is touched.
    expect(Object.keys(written.data)).toEqual(["lastEventIngestedAt"]);
    expect(result.chunkMinutes).toBeUndefined();
    expect(result.nextChunkMinutes).toBeUndefined();
    expect(written.data["lastEventIngestedAt"]).toEqual(
      new Date(result.completedAt),
    );
  });

  test("a backfill that imports nothing does not touch the connection row", async () => {
    existingUids = new Set(["evt-1"]);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        {
          type: "backfill",
          startTime: new Date(Date.now() - 120 * MINUTE_MS).toISOString(),
          endTime: new Date(Date.now() - 60 * MINUTE_MS).toISOString(),
        },
        overridesFor(fake),
      );

    expect(result.duplicateCount).toBe(1);
    expect(SecurityEventConnectionService.updateOneById).not.toHaveBeenCalled();
  });
});

describe("SecurityEventConnectionPoller.pollConnection", () => {
  test("returns the ingested count of a poll", async () => {
    getJestSpyOn(
      SecurityEventConnectionPoller,
      "executeConnection",
    ).mockResolvedValue({
      status: "success",
      ingestedCount: 7,
    } as never);

    await expect(
      SecurityEventConnectionPoller.pollConnection(makeConnection()),
    ).resolves.toBe(7);
    expect(
      SecurityEventConnectionPoller.executeConnection,
    ).toHaveBeenCalledWith(
      expect.any(SecurityEventConnection),
      { type: "poll" },
      undefined,
    );
  });

  test("a failed poll (already booked on the row) surfaces as a RecordedConnectionPollFailure", async () => {
    getJestSpyOn(
      SecurityEventConnectionPoller,
      "executeConnection",
    ).mockResolvedValue({
      status: "failed",
      ingestedCount: 0,
      error: "Okta token rejected (HTTP 401).",
    } as never);

    const promise: Promise<number> =
      SecurityEventConnectionPoller.pollConnection(makeConnection());

    await expect(promise).rejects.toBeInstanceOf(RecordedConnectionPollFailure);
    await expect(promise).rejects.toThrow("Okta token rejected (HTTP 401).");
  });
});

describe("SecurityEventConnectionPoller.pollAllDueConnections", () => {
  test("polls due and never-polled connections and skips those inside their interval", async () => {
    const now: number = Date.now();
    const notDue: SecurityEventConnection = makeConnection({
      lastPolledAt: new Date(now - 2 * MINUTE_MS),
    });
    const overdue: SecurityEventConnection = makeConnection({
      _id: SECOND_CONNECTION_ID.toString(),
      lastPolledAt: new Date(now - 10 * MINUTE_MS),
    });
    const neverPolled: SecurityEventConnection = makeConnection({
      _id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3",
    });
    getJestSpyOn(SecurityEventConnectionService, "findBy").mockResolvedValue([
      notDue,
      overdue,
      neverPolled,
    ] as never);
    const pollSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      SecurityEventConnectionPoller,
      "pollConnection",
    ).mockResolvedValue(0 as never);

    await SecurityEventConnectionPoller.pollAllDueConnections();

    expect(SecurityEventConnectionService.findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: { isEnabled: true },
        props: { isRoot: true },
      }),
    );
    expect(
      pollSpy.mock.calls.map((call: Array<unknown>): string | undefined => {
        return (call[0] as SecurityEventConnection)._id;
      }),
    ).toEqual([
      SECOND_CONNECTION_ID.toString(),
      "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3",
    ]);
    // Successful polls own their bookkeeping; the loop writes nothing.
    expect(SecurityEventConnectionService.updateOneById).not.toHaveBeenCalled();
  });

  test("a zero or missing interval is treated as at least one minute", async () => {
    const connection: SecurityEventConnection = makeConnection({
      pollIntervalInMinutes: 0,
      lastPolledAt: new Date(Date.now() - 30 * 1000),
    });
    getJestSpyOn(SecurityEventConnectionService, "findBy").mockResolvedValue([
      connection,
    ] as never);
    const pollSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      SecurityEventConnectionPoller,
      "pollConnection",
    ).mockResolvedValue(0 as never);

    await SecurityEventConnectionPoller.pollAllDueConnections();

    // Polled 30 seconds ago with a "0" interval read as 5 minutes: not due.
    expect(pollSpy).not.toHaveBeenCalled();
  });

  test("an unexpected failure is stamped on the row through recordFailure, redacted, and the loop continues", async () => {
    const first: SecurityEventConnection = makeConnection();
    const second: SecurityEventConnection = makeConnection({
      _id: SECOND_CONNECTION_ID.toString(),
    });
    getJestSpyOn(SecurityEventConnectionService, "findBy").mockResolvedValue([
      first,
      second,
    ] as never);
    const recordSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      ConnectorErrorMessage,
      "recordFailure",
    );
    const pollSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      SecurityEventConnectionPoller,
      "pollConnection",
    ).mockRejectedValue(
      new Error(
        `Okta token exchange failed (HTTP 401): client_secret=${SECRET_VALUE}`,
      ) as never,
    );

    await expect(
      SecurityEventConnectionPoller.pollAllDueConnections(),
    ).resolves.toBeUndefined();

    expect(pollSpy).toHaveBeenCalledTimes(2);
    expect(recordSpy).toHaveBeenCalledTimes(2);
    expect(recordSpy.mock.calls[0]![0]).toEqual(
      expect.objectContaining({
        label: expect.stringContaining(CONNECTION_ID.toString()),
      }),
    );
    expect(SecurityEventConnectionService.updateOneById).toHaveBeenCalledTimes(
      2,
    );
    const written: ConnectionUpdateCall = updateCall();
    expect(written.id.toString()).toBe(CONNECTION_ID.toString());
    expect(written.data["lastPolledAt"]).toBeInstanceOf(Date);
    expect(written.data["lastError"]).toContain("Okta token exchange failed");
    expect(written.data["lastError"]).not.toContain(SECRET_VALUE);
    expect(updateCall(1).id.toString()).toBe(SECOND_CONNECTION_ID.toString());
  });

  test("a failure the poll already recorded on the row is not stamped a second time", async () => {
    getJestSpyOn(SecurityEventConnectionService, "findBy").mockResolvedValue([
      makeConnection(),
      makeConnection({ _id: SECOND_CONNECTION_ID.toString() }),
    ] as never);
    const pollSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      SecurityEventConnectionPoller,
      "pollConnection",
    ).mockRejectedValue(
      new RecordedConnectionPollFailure("already on the row") as never,
    );

    await SecurityEventConnectionPoller.pollAllDueConnections();

    expect(pollSpy).toHaveBeenCalledTimes(2);
    expect(SecurityEventConnectionService.updateOneById).not.toHaveBeenCalled();
  });

  test("a rejected bookkeeping write does not abandon the connections behind it", async () => {
    getJestSpyOn(SecurityEventConnectionService, "findBy").mockResolvedValue([
      makeConnection(),
      makeConnection({ _id: SECOND_CONNECTION_ID.toString() }),
    ] as never);
    const updateSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      SecurityEventConnectionService,
      "updateOneById",
    ).mockRejectedValue(new Error("deadlock detected") as never);
    const pollSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      SecurityEventConnectionPoller,
      "pollConnection",
    ).mockRejectedValue(new Error("token exchange failed") as never);

    await expect(
      SecurityEventConnectionPoller.pollAllDueConnections(),
    ).resolves.toBeUndefined();

    expect(pollSpy).toHaveBeenCalledTimes(2);
    expect(updateSpy).toHaveBeenCalledTimes(2);
  });

  test("a connection without an id is attempted but nothing is stamped", async () => {
    const withoutId: SecurityEventConnection = makeConnection();
    delete withoutId._id;
    getJestSpyOn(SecurityEventConnectionService, "findBy").mockResolvedValue([
      withoutId,
    ] as never);
    getJestSpyOn(
      SecurityEventConnectionPoller,
      "pollConnection",
    ).mockRejectedValue(new Error("boom") as never);

    await SecurityEventConnectionPoller.pollAllDueConnections();

    expect(SecurityEventConnectionService.updateOneById).not.toHaveBeenCalled();
  });
});

/*
 * Review finding F1, end to end: many scheduled polls in a row against a
 * fake source that holds more records than one run can read. The fake
 * honours maxRequests and maxEvents with a fixed page size, filters on
 * creation time with an inclusive start and exclusive end, and either
 * reads in ascending creation order and reports resumeAfter (Okta, AWS,
 * Sentinel, Falcon, Elastic, Splunk) or returns newest first and cannot
 * resume. Each poll feeds the next one the cursor and lastPollResult it
 * wrote, the clock moves five minutes per poll, and storage dedupes by id,
 * exactly as the real connection row and ClickHouse would.
 */
const SIMULATED_PAGE_SIZE: number = 25;
const SIMULATED_RUN_CAPACITY: number = SIMULATED_PAGE_SIZE * MAX_FETCH_REQUESTS;
const SIMULATED_POLL_INTERVAL_IN_MINUTES: number = 5;

interface SourceRecord {
  uid: string;
  createdAt: Date;
}

interface SimulatedSource {
  records: Array<SourceRecord>;
  order: "ascending" | "newestFirst";
  failNext?: Error | undefined;
  fetchWindows: Array<ConnectorFetchWindow>;
}

interface SimulationState {
  now: Date;
  cursor: string | undefined;
  lastPollResult: JSONObject | undefined;
  lastError: string | null | undefined;
  imported: Set<string>;
  insertedCount: number;
}

interface SimulatedPoll {
  index: number;
  cursorBefore: string | undefined;
  result: SecurityEventConnectionRunResult;
  written: JSONObject;
}

function makeSimulatedConnector(
  source: SimulatedSource,
  provider: SecurityEventConnectorProvider,
): SecurityEventConnector {
  return {
    provider,
    validateSettings: (): void => {
      return;
    },
    testConnection: (): Promise<Array<SecurityConnectorCheck>> => {
      return Promise.resolve([]);
    },
    fetchEvents: (
      _settings: SecurityConnectorSettings,
      window: ConnectorFetchWindow,
      options: ConnectorFetchOptions,
    ): Promise<ConnectorFetchResult> => {
      source.fetchWindows.push(window);

      if (source.failNext) {
        const failure: Error = source.failNext;
        source.failNext = undefined;
        return Promise.reject(failure);
      }

      const matching: Array<SourceRecord> = source.records
        .filter((record: SourceRecord): boolean => {
          return (
            record.createdAt >= window.startTime &&
            record.createdAt < window.endTime
          );
        })
        .sort((left: SourceRecord, right: SourceRecord): number => {
          return (
            left.createdAt.getTime() - right.createdAt.getTime() ||
            left.uid.localeCompare(right.uid)
          );
        });

      if (source.order === "newestFirst") {
        matching.reverse();
      }

      const read: Array<SourceRecord> = [];
      let requestCount: number = 0;

      while (
        requestCount < options.maxRequests &&
        read.length < matching.length &&
        read.length < options.maxEvents
      ) {
        requestCount++;
        read.push(
          ...matching.slice(
            read.length,
            Math.min(read.length + SIMULATED_PAGE_SIZE, options.maxEvents),
          ),
        );
      }

      const complete: boolean = read.length === matching.length;
      const last: SourceRecord | undefined = read[read.length - 1];

      return Promise.resolve(
        makeFetchResult(
          read.map((record: SourceRecord): NormalizedSecurityEvent => {
            return makeEvent(record.uid, record.createdAt);
          }),
          {
            complete,
            requestCount: Math.max(1, requestCount),
            warnings: complete
              ? []
              : [
                  `Stopped after ${requestCount} requests; the window was not fully read.`,
                ],
            samples: [],
            resumeAfter:
              !complete && source.order === "ascending" && last
                ? last.createdAt
                : undefined,
          },
        ),
      );
    },
  };
}

function startSimulation(
  now: Date,
  cursor: string | undefined = undefined,
): SimulationState {
  const state: SimulationState = {
    now,
    cursor,
    lastPollResult: undefined,
    lastError: undefined,
    imported: new Set(),
    insertedCount: 0,
  };

  getJestSpyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
    return new Date(state.now.getTime());
  });
  getJestSpyOn(SecurityEventDedupe, "findExistingEventUids").mockImplementation(
    ((query: { ids: Array<string> }): Promise<Set<string>> => {
      return Promise.resolve(
        new Set(
          query.ids.filter((id: string): boolean => {
            return state.imported.has(id);
          }),
        ),
      );
    }) as never,
  );
  getJestSpyOn(SecurityEventService, "insertJsonRows").mockImplementation(((
    rows: Array<JSONObject>,
  ): Promise<void> => {
    for (const row of rows) {
      state.imported.add(row["eventUid"] as string);
    }
    state.insertedCount += rows.length;
    return Promise.resolve();
  }) as never);

  return state;
}

async function runScheduledPolls(data: {
  state: SimulationState;
  source: SimulatedSource;
  provider: SecurityEventConnectorProvider;
  maxPolls: number;
  beforePoll?: ((index: number) => void) | undefined;
  until: (poll: SimulatedPoll) => boolean;
}): Promise<Array<SimulatedPoll>> {
  const connector: SecurityEventConnector = makeSimulatedConnector(
    data.source,
    data.provider,
  );
  const updateSpy: jest.Mock =
    SecurityEventConnectionService.updateOneById as unknown as jest.Mock;
  const polls: Array<SimulatedPoll> = [];

  for (let index: number = 0; index < data.maxPolls; index++) {
    data.beforePoll?.(index);

    const cursorBefore: string | undefined = data.state.cursor;
    const callsBefore: number = updateSpy.mock.calls.length;
    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          provider: data.provider,
          // exactOptionalPropertyTypes: only set what the row actually holds.
          ...(data.state.cursor !== undefined
            ? { cursor: data.state.cursor }
            : {}),
          ...(data.state.lastPollResult !== undefined
            ? { lastPollResult: data.state.lastPollResult }
            : {}),
        }),
        { type: "poll" },
        {
          connector,
          settings: { ...SETTINGS, provider: data.provider },
        },
      );

    expect(updateSpy.mock.calls.length).toBe(callsBefore + 1);
    const written: JSONObject = (
      updateSpy.mock.calls[callsBefore]![0] as ConnectionUpdateCall
    ).data;

    const writtenCursor: unknown = written["cursor"];

    if (typeof writtenCursor === "string") {
      // The F1 invariant: a cursor written after a cursor is strictly later.
      if (cursorBefore !== undefined) {
        expect({
          poll: index,
          advanced: Date.parse(writtenCursor) > Date.parse(cursorBefore),
        }).toEqual({ poll: index, advanced: true });
      }
      data.state.cursor = writtenCursor;
    }

    // A jsonb round trip, as the next reload would return it.
    data.state.lastPollResult = JSON.parse(
      JSON.stringify(written["lastPollResult"]),
    ) as JSONObject;
    data.state.lastError = written["lastError"] as string | null;

    const poll: SimulatedPoll = { index, cursorBefore, result, written };
    polls.push(poll);
    data.state.now = new Date(
      data.state.now.getTime() + SIMULATED_POLL_INTERVAL_IN_MINUTES * MINUTE_MS,
    );

    if (data.until(poll)) {
      break;
    }
  }

  return polls;
}

// The most scheduled polls in a row that left the cursor where it was.
function longestCursorHold(polls: Array<SimulatedPoll>): number {
  let longest: number = 0;
  let current: number = 0;

  for (const poll of polls) {
    current = typeof poll.written["cursor"] === "string" ? 0 : current + 1;
    longest = Math.max(longest, current);
  }

  return longest;
}

function allImported(
  state: SimulationState,
  records: Array<SourceRecord>,
): boolean {
  return records.every((record: SourceRecord): boolean => {
    return state.imported.has(record.uid);
  });
}

function minutesAfter(time: Date, minutes: number): Date {
  return new Date(time.getTime() + minutes * MINUTE_MS);
}

// log2(MAX / MIN) halvings, then the forced advance.
const MAX_POLLS_WITHOUT_CURSOR_MOVE: number =
  Math.ceil(Math.log2(MAX_CHUNK_MINUTES / MIN_CHUNK_MINUTES)) + 1;

describe("SecurityEventConnectionPoller - scheduled polls against a source larger than one run (review finding F1)", () => {
  const NOW: Date = new Date("2026-09-14T12:00:00.000Z");

  test("an ascending source that reports resumeAfter imports every record, including ones created while it catches up", async () => {
    const state: SimulationState = startSimulation(NOW);
    const source: SimulatedSource = {
      records: [],
      order: "ascending",
      fetchWindows: [],
    };
    const backlogStart: Date = minutesAfter(NOW, -20 * 60);

    // Eight hours of backlog, five records a minute: almost five runs' worth.
    for (let index: number = 0; index < 2400; index++) {
      source.records.push({
        uid: `backlog-${index}`,
        createdAt: new Date(backlogStart.getTime() + index * 12 * 1000),
      });
    }
    expect(source.records.length).toBeGreaterThan(4 * SIMULATED_RUN_CAPACITY);

    const polls: Array<SimulatedPoll> = await runScheduledPolls({
      state,
      source,
      provider: PROVIDER,
      maxPolls: 20,
      beforePoll: (index: number): void => {
        if (index === 0) {
          return;
        }

        // Ten records created since the previous poll.
        for (let arrival: number = 0; arrival < 10; arrival++) {
          source.records.push({
            uid: `arrival-${index}-${arrival}`,
            createdAt: new Date(
              state.now.getTime() -
                SIMULATED_POLL_INTERVAL_IN_MINUTES * MINUTE_MS +
                arrival * 30 * 1000,
            ),
          });
        }
      },
      until: (poll: SimulatedPoll): boolean => {
        return poll.result.complete && allImported(state, source.records);
      },
    });

    expect(polls.length).toBeLessThanOrEqual(8);
    expect(polls[polls.length - 1]!.result.status).toBe("success");
    expect(state.imported.size).toBe(source.records.length);
    // The overlap re-reads are deduplicated: every record is written once.
    expect(state.insertedCount).toBe(source.records.length);

    // Every poll before the last resumed, so the cursor moved every time.
    for (const poll of polls.slice(0, -1)) {
      expect({
        poll: poll.index,
        status: poll.result.status,
        cursor: poll.written["cursor"],
        nextChunkMinutes: poll.result.nextChunkMinutes,
      }).toEqual({
        poll: poll.index,
        status: "partial",
        cursor: expect.any(String),
        // A resumed poll keeps the chunk it was given (a full day here).
        nextChunkMinutes: 1440,
      });
      expect(
        poll.result.warnings.some((warning: string): boolean => {
          return warning.includes("the next poll resumes from there");
        }),
      ).toBe(true);
    }

    expect(longestCursorHold(polls)).toBe(0);
    expect(
      polls.some((poll: SimulatedPoll): boolean => {
        return poll.result.forcedAdvance === true;
      }),
    ).toBe(false);
    expect(state.lastError).toBeNull();
  });

  test("a source that cannot resume narrows by halves around a burst, moves past it, then doubles back to a day", async () => {
    const provider: SecurityEventConnectorProvider =
      SecurityEventConnectorProvider.MicrosoftDefenderXdr;
    // The chunk arithmetic below assumes a one minute overlap.
    expect(
      getSecurityEventConnectorDefinition(provider)!.cursorOverlapInMinutes,
    ).toBe(1);
    const cursor: Date = new Date("2026-09-11T12:00:00.000Z");
    const state: SimulationState = startSimulation(NOW, cursor.toISOString());
    const source: SimulatedSource = {
      records: [
        { uid: "early", createdAt: minutesAfter(cursor, 10) },
        { uid: "late", createdAt: minutesAfter(cursor, 300) },
      ],
      order: "newestFirst",
      fetchWindows: [],
    };

    // 600 records in ten minutes: more than one run, less than one run per five minutes.
    for (let index: number = 0; index < 600; index++) {
      source.records.push({
        uid: `burst-${index}`,
        createdAt: new Date(minutesAfter(cursor, 90).getTime() + index * 1000),
      });
    }
    expect(source.records.length).toBeGreaterThan(SIMULATED_RUN_CAPACITY);

    const polls: Array<SimulatedPoll> = await runScheduledPolls({
      state,
      source,
      provider,
      maxPolls: 20,
      until: (): boolean => {
        return false;
      },
    });

    expect(
      polls.map((poll: SimulatedPoll): number | undefined => {
        return poll.result.chunkMinutes;
      }),
    ).toEqual([
      1440, 720, 360, 180, 90, 180, 90, 45, 22, 11, 5, 10, 20, 40, 80, 160, 320,
      640, 1280, 1440,
    ]);
    expect(
      polls.map((poll: SimulatedPoll): number | undefined => {
        return poll.result.nextChunkMinutes;
      }),
    ).toEqual([
      720, 360, 180, 90, 180, 90, 45, 22, 11, 5, 10, 20, 40, 80, 160, 320, 640,
      1280, 1440, 1440,
    ]);
    expect(
      polls.map((poll: SimulatedPoll): string => {
        return poll.result.status;
      }),
    ).toEqual([
      "partial",
      "partial",
      "partial",
      "partial",
      "success",
      "partial",
      "partial",
      "partial",
      "partial",
      "partial",
      "success",
      "success",
      "empty",
      "empty",
      "empty",
      "success",
      "empty",
      "empty",
      "empty",
      "empty",
    ]);
    expect(polls[0]!.result.warnings).toContain(
      "This window holds more records than one poll can read; the next poll reads a 720 minute window from the same starting point.",
    );
    // The first narrowed window reads from the same start, half as far.
    expect(source.fetchWindows[1]!.startTime.toISOString()).toBe(
      source.fetchWindows[0]!.startTime.toISOString(),
    );
    expect(source.fetchWindows[1]!.endTime.toISOString()).toBe(
      minutesAfter(cursor, 720).toISOString(),
    );

    expect(longestCursorHold(polls)).toBeLessThanOrEqual(
      MAX_POLLS_WITHOUT_CURSOR_MOVE,
    );
    expect(
      polls.some((poll: SimulatedPoll): boolean => {
        return poll.result.forcedAdvance === true;
      }),
    ).toBe(false);
    expect(allImported(state, source.records)).toBe(true);
    expect(state.insertedCount).toBe(source.records.length);
    expect(state.lastError).toBeNull();
  });

  test.each<["ascending" | "newestFirst", number]>([
    // Identical timestamps: an ascending reader cannot resume inside the burst.
    ["ascending", 0],
    ["newestFirst", 50],
  ])(
    "a one-minute burst larger than one run (%s source, 10 minute overlap) forces exactly one advance, then newer records import",
    async (order: "ascending" | "newestFirst", spacingInMs: number) => {
      /*
       * A long overlap and no late sweep, whose windows would reach back
       * over the burst minute by design (#12570).
       */
      const provider: SecurityEventConnectorProvider =
        SecurityEventConnectorProvider.Cloudflare;
      const definition: SecurityEventConnectorDefinition =
        getSecurityEventConnectorDefinition(provider)!;
      expect(definition.cursorOverlapInMinutes).toBe(10);
      expect(definition.lateSweep).toBeUndefined();
      const cursor: Date = new Date("2026-09-11T12:00:00.000Z");
      const burstMinute: Date = minutesAfter(cursor, 60);
      const state: SimulationState = startSimulation(NOW, cursor.toISOString());
      const source: SimulatedSource = {
        records: [],
        order,
        fetchWindows: [],
      };

      for (let index: number = 0; index < 700; index++) {
        source.records.push({
          uid: `burst-${index}`,
          createdAt: new Date(burstMinute.getTime() + index * spacingInMs),
        });
      }

      /*
       * Records created right after the burst minute sit inside the next
       * polls' 10 minute overlap: without the overlap floor every one of
       * those polls would overflow on the burst again and skip them.
       */
      const after: Array<SourceRecord> = [];
      for (let minute: number = 61; minute < 91; minute++) {
        after.push({
          uid: `after-${minute}`,
          createdAt: minutesAfter(cursor, minute),
        });
      }
      for (let minute: number = 120; minute < 170; minute++) {
        after.push({
          uid: `later-${minute}`,
          createdAt: minutesAfter(cursor, minute),
        });
      }
      source.records.push(...after);

      const polls: Array<SimulatedPoll> = await runScheduledPolls({
        state,
        source,
        provider,
        maxPolls: 40,
        until: (poll: SimulatedPoll): boolean => {
          // A newest-first reader imports the later records early, so also wait for the cursor to pass them.
          return (
            poll.result.complete &&
            allImported(state, after) &&
            Date.parse(state.cursor || "") >=
              minutesAfter(cursor, 170).getTime()
          );
        },
      });

      const forced: Array<SimulatedPoll> = polls.filter(
        (poll: SimulatedPoll): boolean => {
          return poll.result.forcedAdvance === true;
        },
      );
      expect(forced).toHaveLength(1);

      const forcedPoll: SimulatedPoll = forced[0]!;
      const floor: Date = minutesAfter(burstMinute, 1);
      const forcedMessage: string = `More records were created in the one minute from ${burstMinute.toISOString()} to ${floor.toISOString()} than one poll can read. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to recover what one run can read.`;
      expect(forcedPoll.cursorBefore).toBe(burstMinute.toISOString());
      expect(forcedPoll.result.chunkMinutes).toBe(MIN_CHUNK_MINUTES);
      expect(forcedPoll.written["cursor"]).toBe(floor.toISOString());
      expect(forcedPoll.result.overlapFloor).toBe(floor.toISOString());
      expect(
        String(forcedPoll.written["lastError"]).startsWith(forcedMessage),
      ).toBe(true);

      // No window after the forced advance reaches back over the burst minute.
      for (const window of source.fetchWindows.slice(forcedPoll.index + 1)) {
        expect(window.startTime.getTime()).toBeGreaterThanOrEqual(
          floor.getTime(),
        );
      }

      // The next poll reads its minute and the chunk starts doubling again.
      const nextPoll: SimulatedPoll = polls[forcedPoll.index + 1]!;
      expect(nextPoll.result.complete).toBe(true);
      expect(nextPoll.result.nextChunkMinutes).toBe(2 * MIN_CHUNK_MINUTES);

      // The floor is dropped once cursor - overlap no longer reaches it.
      const lastPoll: SimulatedPoll = polls[polls.length - 1]!;
      expect(lastPoll.result.overlapFloor).toBeUndefined();

      expect(longestCursorHold(polls)).toBeLessThanOrEqual(
        MAX_POLLS_WITHOUT_CURSOR_MOVE,
      );
      expect(allImported(state, after)).toBe(true);
      expect(lastPoll.result.complete).toBe(true);
      expect(state.lastError).toBeNull();
    },
  );

  test("a failed poll in the middle of narrowing leaves the chunk and the cursor exactly where they were", async () => {
    const provider: SecurityEventConnectorProvider =
      SecurityEventConnectorProvider.MicrosoftDefenderXdr;
    const cursor: Date = new Date("2026-09-11T12:00:00.000Z");
    const state: SimulationState = startSimulation(NOW, cursor.toISOString());
    const source: SimulatedSource = {
      records: [],
      order: "newestFirst",
      fetchWindows: [],
    };

    for (let index: number = 0; index < 600; index++) {
      source.records.push({
        uid: `burst-${index}`,
        createdAt: new Date(minutesAfter(cursor, 90).getTime() + index * 1000),
      });
    }

    const polls: Array<SimulatedPoll> = await runScheduledPolls({
      state,
      source,
      provider,
      maxPolls: 8,
      beforePoll: (index: number): void => {
        if (index === 2) {
          source.failNext = new Error(
            "Microsoft Graph request failed (HTTP 503): service unavailable",
          );
        }
      },
      until: (): boolean => {
        return false;
      },
    });

    const failed: SimulatedPoll = polls[2]!;
    expect(failed.result.status).toBe("failed");
    expect(failed.result.chunkMinutes).toBe(360);
    expect(failed.result.nextChunkMinutes).toBe(360);
    expect("cursor" in failed.written).toBe(false);
    expect(failed.written["lastError"]).toContain("HTTP 503");

    // The same sequence as without the failure, with the failed poll repeated.
    expect(
      polls.map((poll: SimulatedPoll): number | undefined => {
        return poll.result.chunkMinutes;
      }),
    ).toEqual([1440, 720, 360, 360, 180, 90, 180, 90]);
    expect(source.fetchWindows[3]!.startTime.toISOString()).toBe(
      source.fetchWindows[2]!.startTime.toISOString(),
    );
    expect(source.fetchWindows[3]!.endTime.toISOString()).toBe(
      source.fetchWindows[2]!.endTime.toISOString(),
    );
  });
});

/*
 * What a connector that reads one window in several passes needs from this
 * loop to run with the parity the retired Google SecOps poller had: its own
 * fetch budget, the operation and the poll interval in the fetch options,
 * one check per pass, a read summary that is never green for a read that
 * did not finish, its diagnostics kept on the run, and a failed run named
 * after the pass that failed.
 */

function historicalRun(
  type: "preview" | "backfill",
): SecurityEventConnectionRunOptions {
  return {
    type,
    startTime: new Date(Date.now() - 120 * MINUTE_MS).toISOString(),
    endTime: new Date(Date.now() - 60 * MINUTE_MS).toISOString(),
  };
}

function runOptionsFor(
  type: SecurityEventConnectionRunOptions["type"],
): SecurityEventConnectionRunOptions {
  return type === "preview" || type === "backfill"
    ? historicalRun(type)
    : { type };
}

function checkKeysAndStatuses(
  result: SecurityEventConnectionRunResult,
): Array<string> {
  return result.checks.map((item: SecurityConnectorCheck): string => {
    return `${item.key}:${item.status}`;
  });
}

function withBudget(
  fake: FakeConnector,
  fetchBudget: ConnectorFetchBudget | undefined,
): SecurityEventConnector {
  return { ...fake.connector, fetchBudget };
}

const PASS_CHECKS: Array<SecurityConnectorCheck> = [
  check(
    "rule-detections-read",
    "pass",
    "Read 12 rule detections by created time.",
  ),
  check(
    "curated-detections-read",
    "warn",
    "Curated detections are not available to this service account (HTTP 403).",
  ),
  check("alerts-view-read", "pass", "Read 3 alerts from the alerts view."),
];

const PROVIDER_DETAILS: JSONObject = {
  basis: "created-time",
  includeNonAlertingDetections: false,
  sourceCounts: { ruleDetections: 12, curatedDetections: 0, alertsView: 3 },
  creationLag: { measured: 15, lateCount: 1, maxLagMinutes: 42 },
};

describe("SecurityEventConnectionPoller.resolveFetchBudget", () => {
  function resolve(
    fetchBudget: ConnectorFetchBudget | undefined,
  ): ResolvedFetchBudget {
    return SecurityEventConnectionPoller.resolveFetchBudget(
      withBudget(makeFakeConnector({}), fetchBudget),
    );
  }

  test.each<[string, ConnectorFetchBudget | undefined]>([
    ["no budget", undefined],
    ["an empty budget", {}],
  ])(
    "a connector with %s gets the defaults and no wall clock",
    (_label: string, fetchBudget: ConnectorFetchBudget | undefined) => {
      const budget: ResolvedFetchBudget = resolve(fetchBudget);

      expect(budget).toEqual({
        maxRequests: MAX_FETCH_REQUESTS,
        maxEvents: MAX_EVENTS_PER_RUN,
      });
      expect(budget).not.toHaveProperty("maxDurationMs");
    },
  );

  test.each<[string, ConnectorFetchBudget, ResolvedFetchBudget]>([
    [
      "only maxRequests",
      { maxRequests: 36 },
      { maxRequests: 36, maxEvents: MAX_EVENTS_PER_RUN },
    ],
    [
      "only maxEvents",
      { maxEvents: 36000 },
      { maxRequests: MAX_FETCH_REQUESTS, maxEvents: 36000 },
    ],
    [
      "only maxDurationMs",
      { maxDurationMs: 240000 },
      {
        maxRequests: MAX_FETCH_REQUESTS,
        maxEvents: MAX_EVENTS_PER_RUN,
        maxDurationMs: 240000,
      },
    ],
    [
      "every field",
      { maxRequests: 36, maxEvents: 36000, maxDurationMs: 240000 },
      { maxRequests: 36, maxEvents: 36000, maxDurationMs: 240000 },
    ],
    [
      "values below the defaults (a budget may tighten a bound too)",
      { maxRequests: 5, maxEvents: 100, maxDurationMs: 1000 },
      { maxRequests: 5, maxEvents: 100, maxDurationMs: 1000 },
    ],
  ])(
    "overrides field by field: %s",
    (
      _label: string,
      fetchBudget: ConnectorFetchBudget,
      expected: ResolvedFetchBudget,
    ) => {
      const budget: ResolvedFetchBudget = resolve(fetchBudget);

      expect(budget).toEqual(expected);

      if (expected.maxDurationMs === undefined) {
        expect(budget).not.toHaveProperty("maxDurationMs");
      }
    },
  );

  test.each([0, -0, -1, -0.5, NaN, Infinity, -Infinity, "30", null, true])(
    "an override of %j is ignored for every field",
    (value: unknown) => {
      const budget: ResolvedFetchBudget = resolve({
        maxRequests: value as never,
        maxEvents: value as never,
        maxDurationMs: value as never,
      });

      expect(budget).toEqual({
        maxRequests: MAX_FETCH_REQUESTS,
        maxEvents: MAX_EVENTS_PER_RUN,
      });
      expect(budget).not.toHaveProperty("maxDurationMs");
    },
  );

  test("an invalid field is ignored without discarding the valid ones beside it", () => {
    const first: ResolvedFetchBudget = resolve({
      maxRequests: 0,
      maxEvents: 36000,
      maxDurationMs: NaN,
    });
    const second: ResolvedFetchBudget = resolve({
      maxRequests: 36,
      maxEvents: -5,
      maxDurationMs: 240000,
    });

    expect(first).toEqual({
      maxRequests: MAX_FETCH_REQUESTS,
      maxEvents: 36000,
    });
    expect(first).not.toHaveProperty("maxDurationMs");
    expect(second).toEqual({
      maxRequests: 36,
      maxEvents: MAX_EVENTS_PER_RUN,
      maxDurationMs: 240000,
    });
  });
});

describe("SecurityEventConnectionPoller.executeConnection - fetch options", () => {
  test.each<["poll" | "preview" | "backfill"]>([
    ["poll"],
    ["preview"],
    ["backfill"],
  ])(
    "a %s tells the connector which operation it serves",
    async (type: "poll" | "preview" | "backfill") => {
      const fake: FakeConnector = makeFakeConnector({});

      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        runOptionsFor(type),
        overridesFor(fake),
      );

      expect(fake.fetchCalls).toHaveLength(1);
      expect(fake.fetchCalls[0]!.options.purpose).toBe(type);
    },
  );

  test("a test run never fetches, so no connector is ever asked to fetch for a test", async () => {
    const fake: FakeConnector = makeFakeConnector({
      checks: [check("authentication", "pass")],
    });

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection(),
      { type: "test" },
      overridesFor(fake),
    );

    expect(fake.fetchCalls).toHaveLength(0);
  });

  test.each<[number | undefined, number]>([
    [30, 30],
    [1, 1],
    [1440, 1440],
    [0, 5],
    [undefined, 5],
  ])(
    "a connection polling every %j minutes tells the connector %j, the interval the scheduler applies",
    async (interval: number | undefined, expected: number) => {
      const fake: FakeConnector = makeFakeConnector({});

      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ pollIntervalInMinutes: interval as number }),
        { type: "poll" },
        overridesFor(fake),
      );

      expect(fake.fetchCalls[0]!.options.pollIntervalInMinutes).toBe(expected);
    },
  );

  test.each<["poll" | "preview" | "backfill"]>([
    ["poll"],
    ["preview"],
    ["backfill"],
  ])(
    "a connector's fetch budget replaces the defaults for a %s",
    async (type: "poll" | "preview" | "backfill") => {
      const fake: FakeConnector = makeFakeConnector({});

      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ pollIntervalInMinutes: 10 }),
        runOptionsFor(type),
        {
          connector: withBudget(fake, {
            maxRequests: 36,
            maxEvents: 36000,
            maxDurationMs: 240000,
          }),
          settings: SETTINGS,
        },
      );

      expect(fake.fetchCalls[0]!.options).toEqual({
        maxRequests: 36,
        maxEvents: 36000,
        maxDurationMs: 240000,
        requestTimeoutInMs: POLL_REQUEST_TIMEOUT_IN_MS,
        sampleLimit: MAX_DIAGNOSTIC_SAMPLES,
        purpose: type,
        pollIntervalInMinutes: 10,
      });
    },
  );

  test("an invalid budget falls back to the defaults when the fetch is made", async () => {
    const fake: FakeConnector = makeFakeConnector({});

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection(),
      { type: "poll" },
      {
        connector: withBudget(fake, {
          maxRequests: 0,
          maxEvents: 500,
          maxDurationMs: -1,
        }),
        settings: SETTINGS,
      },
    );

    expect(fake.fetchCalls[0]!.options.maxRequests).toBe(MAX_FETCH_REQUESTS);
    expect(fake.fetchCalls[0]!.options.maxEvents).toBe(500);
    expect(fake.fetchCalls[0]!.options).not.toHaveProperty("maxDurationMs");
  });

  test("without overrides the registry's connector brings its own budget", async () => {
    getJestSpyOn(
      SecurityEventConnectionService,
      "findOneById",
    ).mockResolvedValue(makeConnection() as never);
    const fake: FakeConnector = makeFakeConnector({});
    (
      SecurityEventConnectorRegistry.getConnector as unknown as jest.Mock
    ).mockReturnValue(withBudget(fake, { maxRequests: 36 }));

    await SecurityEventConnectionPoller.executeConnection(makeConnection(), {
      type: "poll",
    });

    expect(fake.fetchCalls[0]!.options.maxRequests).toBe(36);
    expect(fake.fetchCalls[0]!.options.maxEvents).toBe(MAX_EVENTS_PER_RUN);
  });
});

describe("SecurityEventConnectionPoller.executeConnection - per-pass checks and the read summary", () => {
  test("a poll records the connector's pass checks verbatim, in order, between configuration and the read summary", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")], { checks: PASS_CHECKS }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "rule-detections-read:pass",
      "curated-detections-read:warn",
      "alerts-view-read:pass",
      "read:pass",
      "import:pass",
    ]);
    expect(result.checks.slice(1, 4)).toEqual(PASS_CHECKS);
    // A pass that warned without leaving the window unread is not partial.
    expect(result.status).toBe("success");
    expect(
      (updateCall().data["lastPollResult"] as unknown as JSONObject)["checks"],
    ).toEqual(result.checks);
  });

  test("a preview records the pass checks before the read summary too, with no import step", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")], { checks: PASS_CHECKS }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        historicalRun("preview"),
        overridesFor(fake),
      );

    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "rule-detections-read:pass",
      "curated-detections-read:warn",
      "alerts-view-read:pass",
      "read:pass",
    ]);
  });

  test("an empty pass list adds nothing", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([], { checks: [] }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "read:pass",
      "import:pass",
    ]);
  });

  test("a read the connector could not finish is a warning that says so, never a pass", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")], {
        complete: false,
        requestCount: MAX_FETCH_REQUESTS,
        warnings: ["Stopped by the search page budget after 20 requests."],
        checks: [
          check(
            "rule-detections-read",
            "warn",
            "Stopped by the search page budget after 20 requests.",
          ),
        ],
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({
          cursor: new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS).toISOString(),
        }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("partial");
    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "rule-detections-read:warn",
      "read:warn",
      "import:pass",
    ]);
    expect(findCheck(result, "read").message).toBe(
      `1 ${DEFINITION.importedRecordName}s recognized; 0 rejected; 0 failed; ${MAX_FETCH_REQUESTS} requests. The window was not read completely; the warnings say what stopped the read.`,
    );
  });

  test("a complete read keeps the plain summary message", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1"), makeEvent("evt-2")]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    const read: SecurityConnectorCheck = findCheck(result, "read");
    expect(read.status).toBe("pass");
    expect(read.message).toBe(
      `2 ${DEFINITION.importedRecordName}s recognized; 0 rejected; 0 failed; 1 request.`,
    );
  });

  test.each<
    [
      string,
      Partial<ConnectorFetchResult>,
      SecurityConnectorCheck["status"],
      SecurityEventConnectionRunResult["status"],
    ]
  >([
    ["complete and clean", {}, "pass", "success"],
    ["incomplete", { complete: false }, "warn", "partial"],
    [
      "complete with rejected records",
      { rejectedCount: 2, fetchedCount: 3 },
      "warn",
      "success",
    ],
    [
      "incomplete with rejected records",
      { complete: false, rejectedCount: 2, fetchedCount: 3 },
      "warn",
      "partial",
    ],
    [
      "complete with normalization failures",
      { failedCount: 1, fetchedCount: 2 },
      "fail",
      "partial",
    ],
    [
      "incomplete with normalization failures",
      { complete: false, failedCount: 1, fetchedCount: 2 },
      "fail",
      "partial",
    ],
  ])(
    "a preview whose fetch is %s gets a %s read summary and a %s run",
    async (
      _label: string,
      overrides: Partial<ConnectorFetchResult>,
      readStatus: SecurityConnectorCheck["status"],
      runStatus: SecurityEventConnectionRunResult["status"],
    ) => {
      const fake: FakeConnector = makeFakeConnector({
        fetch: makeFetchResult([makeEvent("evt-1")], overrides),
      });

      const result: SecurityEventConnectionRunResult =
        await SecurityEventConnectionPoller.executeConnection(
          makeConnection(),
          historicalRun("preview"),
          overridesFor(fake),
        );

      const read: SecurityConnectorCheck = findCheck(result, "read");
      expect(read.status).toBe(readStatus);
      expect(result.status).toBe(runStatus);
      expect(read.message.endsWith("stopped the read.")).toBe(
        overrides.complete === false,
      );
    },
  );
});

describe("SecurityEventConnectionPoller.executeConnection - provider details", () => {
  test("a poll keeps the connector's details on the run result and in the stored lastPollResult", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")], {
        details: PROVIDER_DETAILS,
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.providerDetails).toEqual(PROVIDER_DETAILS);
    expect(
      (updateCall().data["lastPollResult"] as unknown as JSONObject)[
        "providerDetails"
      ],
    ).toEqual(PROVIDER_DETAILS);
  });

  test.each<["preview" | "backfill"]>([["preview"], ["backfill"]])(
    "a %s keeps them too",
    async (type: "preview" | "backfill") => {
      const fake: FakeConnector = makeFakeConnector({
        fetch: makeFetchResult([makeEvent("evt-1")], {
          details: { ...PROVIDER_DETAILS, basis: "detection-time" },
        }),
      });

      const result: SecurityEventConnectionRunResult =
        await SecurityEventConnectionPoller.executeConnection(
          makeConnection(),
          historicalRun(type),
          overridesFor(fake),
        );

      expect(result.providerDetails).toEqual({
        ...PROVIDER_DETAILS,
        basis: "detection-time",
      });
    },
  );

  test("a fetch without details leaves providerDetails off the run", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result).not.toHaveProperty("providerDetails");
  });

  test("details and pass checks survive a failure after the read, and the failure is named after the import", async () => {
    getJestSpyOn(
      SecurityEventDedupe,
      "findExistingEventUids",
    ).mockRejectedValue(new Error("Cluster oneuptime not found") as never);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")], {
        details: PROVIDER_DETAILS,
        checks: PASS_CHECKS,
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.providerDetails).toEqual(PROVIDER_DETAILS);
    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "rule-detections-read:pass",
      "curated-detections-read:warn",
      "alerts-view-read:pass",
      "read:pass",
      "failure:fail",
    ]);
    expect(findCheck(result, "failure").name).toBe("Import records");
  });

  test("a fetch that throws leaves no provider details", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: new Error("Okta system log read failed (HTTP 503): unavailable"),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result).not.toHaveProperty("providerDetails");
  });
});

describe("SecurityEventConnectionPoller.executeConnection - a failed pass names the failure", () => {
  const READ_PHASE: string = `Read ${DEFINITION.importedRecordName}s from ${DEFINITION.title}`;

  function failingPass(
    name: string,
    remediation?: string | undefined,
  ): SecurityConnectorCheck {
    return {
      key: "curated-detections-read",
      name,
      status: "fail",
      durationMs: 3,
      message: "HTTP 500 from the curated detections search.",
      ...(remediation ? { remediation } : {}),
    };
  }

  test("the passes that ran are kept and the failure is named after the pass that threw, with its remediation and the redacted error", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const error: Error = attachConnectorChecks(
      new Error(
        `Google SecOps legacySearchCuratedDetections failed (HTTP 500): client_secret=${SECRET_VALUE}`,
      ),
      [
        PASS_CHECKS[0]!,
        failingPass(
          "Read curated rule detections by created time",
          "Google returned a server error; the next poll retries this window.",
        ),
      ],
    );
    const fake: FakeConnector = makeFakeConnector({ fetch: error });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: cursor.toISOString() }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result.status).toBe("failed");
    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "rule-detections-read:pass",
      "failure:fail",
    ]);
    const failure: SecurityConnectorCheck = findCheck(result, "failure");
    expect(failure.name).toBe("Read curated rule detections by created time");
    expect(failure.remediation).toBe(
      "Google returned a server error; the next poll retries this window.",
    );
    expect(failure.message).toBe(result.error);
    expect(result.error).toContain(
      "Google SecOps legacySearchCuratedDetections failed (HTTP 500)",
    );
    expect(result.error).not.toContain(SECRET_VALUE);
    expect(JSON.stringify(result)).not.toContain(SECRET_VALUE);

    // Still an ordinary failure for the cursor: held, chunk kept.
    const written: ConnectionUpdateCall = updateCall();
    expect("cursor" in written.data).toBe(false);
    expect(written.data["lastError"]).toBe(result.error);
    expect(result.nextChunkMinutes).toBe(MAX_CHUNK_MINUTES);
  });

  test("attached checks without a failure are all kept and the phase names the failure", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: attachConnectorChecks(new Error("stream ended early"), [
        PASS_CHECKS[0]!,
        PASS_CHECKS[1]!,
      ]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "rule-detections-read:pass",
      "curated-detections-read:warn",
      "failure:fail",
    ]);
    expect(findCheck(result, "failure").name).toBe(READ_PHASE);
    expect(findCheck(result, "failure")).not.toHaveProperty("remediation");
  });

  test("an empty attached list is the same as none", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: attachConnectorChecks(new Error("boom"), []),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "failure:fail",
    ]);
    expect(findCheck(result, "failure").name).toBe(READ_PHASE);
  });

  test("when more than one attached check failed, the last one (the pass that threw) names the failure", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: attachConnectorChecks(new Error("boom"), [
        failingPass("Read rule detections by created time"),
        PASS_CHECKS[2]!,
        failingPass("Read alerts view by detection time"),
      ]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "alerts-view-read:pass",
      "failure:fail",
    ]);
    expect(findCheck(result, "failure").name).toBe(
      "Read alerts view by detection time",
    );
  });

  test("a failing pass without remediation adds none", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: attachConnectorChecks(new Error("boom"), [
        failingPass("Read rule detections by created time"),
      ]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(findCheck(result, "failure").name).toBe(
      "Read rule detections by created time",
    );
    expect(findCheck(result, "failure")).not.toHaveProperty("remediation");
  });

  test("entries in an attached list that are not checks are skipped", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: attachConnectorChecks(new Error("boom"), [
        null,
        "not a check",
        PASS_CHECKS[0]!,
      ] as never),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "rule-detections-read:pass",
      "failure:fail",
    ]);
  });

  test("a thrown value that is not an Error still fails the run under the phase name", async () => {
    const fake: FakeConnector = makeFakeConnector({});
    const connector: SecurityEventConnector = {
      ...fake.connector,
      fetchEvents: (): Promise<ConnectorFetchResult> => {
        return Promise.reject("socket hang up");
      },
    };

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        { connector, settings: SETTINGS },
      );

    expect(result.status).toBe("failed");
    expect(result.error).toBe("socket hang up");
    expect(findCheck(result, "failure").name).toBe(READ_PHASE);
  });

  test("a pass that timed out names the failure and, like any timeout, narrows the next window", async () => {
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: attachConnectorChecks(
        new Error(
          "Google SecOps legacySearchDetections timed out after 60 seconds with no response.",
        ),
        [failingPass("Read rule detections by created time")],
      ),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: cursor.toISOString() }),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(findCheck(result, "failure").name).toBe(
      "Read rule detections by created time",
    );
    expect(result.chunkMinutes).toBe(MAX_CHUNK_MINUTES);
    expect(result.nextChunkMinutes).toBe(MAX_CHUNK_MINUTES / 2);
    expect("cursor" in updateCall().data).toBe(false);
  });
});

describe("SecurityEventConnectionPoller.executeConnection - a failed fetch keeps what its passes gathered", () => {
  /*
   * The retired Google SecOps poller mutated one result through every pass,
   * so its failed run still carried the passes' warnings (the curated HTTP
   * 403 downgrade among them), the request and record counts, and its
   * details. A connector hands the same over with
   * attachConnectorFetchSummary. The failure itself, lastError and the
   * cursor must not change because of it, and a connector that attaches no
   * summary must leave the failed run exactly as it was.
   */
  const CURATED_WARNING: string =
    "Curated rule detections could not be read (HTTP 403); this tenant may not have curated rule access. Rule detections and the alerts view were still read.";
  const BUDGET_WARNING: string =
    "Read rule detections by created time was stopped by the request budget after 20 requests.";
  const CATCH_UP_WARNING: string =
    "Catching up from the saved cursor in 24 hour windows. Later records will be fetched by subsequent polls.";
  const SUMMARY_DETAILS: JSONObject = {
    basis: "created-time",
    sourceCounts: { ruleDetections: 2, curatedDetections: 0, alertsView: 0 },
    includeNonAlertingDetections: false,
  };

  function alertsViewFailure(
    summary?: ConnectorFetchFailureSummary | undefined,
  ): Error {
    const error: Error = attachConnectorChecks(
      new Error(
        `Google SecOps alerts fetch failed (HTTP 500): client_secret=${SECRET_VALUE}`,
      ),
      [
        PASS_CHECKS[0]!,
        PASS_CHECKS[1]!,
        {
          key: "alerts-view-read",
          name: "Read alerts view by detection time",
          status: "fail",
          durationMs: 2,
          message: "HTTP 500 from the alerts view.",
        },
      ],
    );

    return summary ? attachConnectorFetchSummary(error, summary) : error;
  }

  function lastConnectionUpdate(): ConnectionUpdateCall {
    const spy: jest.Mock =
      SecurityEventConnectionService.updateOneById as unknown as jest.Mock;
    expect(spy.mock.calls.length).toBeGreaterThan(0);
    return spy.mock.calls[
      spy.mock.calls.length - 1
    ]![0] as ConnectionUpdateCall;
  }

  function pollWith(
    fetch: Error,
    cursor: Date,
  ): Promise<SecurityEventConnectionRunResult> {
    return SecurityEventConnectionPoller.executeConnection(
      makeConnection({ cursor: cursor.toISOString() }),
      { type: "poll" },
      overridesFor(makeFakeConnector({ fetch })),
    );
  }

  test("the summary's warnings, counts and provider details are kept while the failure, lastError and cursor stay as they were", async () => {
    // Three days behind, so the window raises its own catch-up warning.
    const cursor: Date = new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS);
    const baseline: SecurityEventConnectionRunResult = await pollWith(
      alertsViewFailure(),
      cursor,
    );
    const baselineUpdate: ConnectionUpdateCall = lastConnectionUpdate();

    const result: SecurityEventConnectionRunResult = await pollWith(
      alertsViewFailure({
        // A warning the window already raised, and a repeat, are written once.
        warnings: [
          CURATED_WARNING,
          CATCH_UP_WARNING,
          BUDGET_WARNING,
          CURATED_WARNING,
        ],
        requestCount: 3,
        fetchedCount: 2,
        details: SUMMARY_DETAILS,
      }),
      cursor,
    );
    const written: ConnectionUpdateCall = lastConnectionUpdate();

    expect(baseline.warnings).toEqual([CATCH_UP_WARNING]);
    expect(result.status).toBe("failed");
    expect(result.complete).toBe(false);
    expect(result.warnings).toEqual([
      CATCH_UP_WARNING,
      CURATED_WARNING,
      BUDGET_WARNING,
    ]);
    expect(result.requestCount).toBe(3);
    expect(result.fetchedCount).toBe(2);
    expect(result.ingestedCount).toBe(0);
    expect(result.providerDetails).toEqual(SUMMARY_DETAILS);

    // The failure is booked exactly as it is without a summary.
    expect(result.error).toBe(baseline.error);
    expect(result.error).toContain(
      "Google SecOps alerts fetch failed (HTTP 500)",
    );
    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "rule-detections-read:pass",
      "curated-detections-read:warn",
      "failure:fail",
    ]);
    expect(checkKeysAndStatuses(result)).toEqual(
      checkKeysAndStatuses(baseline),
    );
    expect(result.checks[result.checks.length - 1]!.key).toBe("failure");
    expect(findCheck(result, "failure")).toMatchObject({
      name: "Read alerts view by detection time",
      message: result.error,
    });
    expect(result.chunkMinutes).toBe(baseline.chunkMinutes);
    expect(result.nextChunkMinutes).toBe(baseline.nextChunkMinutes);
    expect(written.data["lastError"]).toBe(result.error);
    expect(written.data["lastError"]).toBe(baselineUpdate.data["lastError"]);
    expect("cursor" in written.data).toBe(false);
    expect("lastSuccessfulPollAt" in written.data).toBe(false);
    expect(written.data["lastPollResult"]).toMatchObject({
      status: "failed",
      requestCount: 3,
      fetchedCount: 2,
      providerDetails: SUMMARY_DETAILS,
    });
    expect(JSON.stringify(result)).not.toContain(SECRET_VALUE);
  });

  test("a connector that attaches no summary leaves the failed run's counts, warnings and details as they were", async () => {
    const result: SecurityEventConnectionRunResult = await pollWith(
      alertsViewFailure(),
      new Date(Date.now() - 10 * MINUTE_MS),
    );

    expect(result.status).toBe("failed");
    expect(result.requestCount).toBe(0);
    expect(result.fetchedCount).toBe(0);
    expect(result.warnings).toEqual([]);
    expect(result).not.toHaveProperty("providerDetails");
    expect(findCheck(result, "failure").name).toBe(
      "Read alerts view by detection time",
    );
    expect(lastConnectionUpdate().data["lastError"]).toBe(result.error);
  });

  test("a malformed summary is ignored like none", async () => {
    const result: SecurityEventConnectionRunResult = await pollWith(
      alertsViewFailure({
        warnings: "not a list",
        requestCount: 3,
        fetchedCount: 2,
        details: SUMMARY_DETAILS,
      } as unknown as ConnectorFetchFailureSummary),
      new Date(Date.now() - 10 * MINUTE_MS),
    );

    expect(result.status).toBe("failed");
    expect(result.requestCount).toBe(0);
    expect(result.fetchedCount).toBe(0);
    expect(result.warnings).toEqual([]);
    expect(result).not.toHaveProperty("providerDetails");
  });

  test("a summary without details keeps its warnings and counts and adds no provider details", async () => {
    const result: SecurityEventConnectionRunResult = await pollWith(
      alertsViewFailure({
        warnings: [CURATED_WARNING],
        requestCount: 1,
        fetchedCount: 0,
      }),
      new Date(Date.now() - 10 * MINUTE_MS),
    );

    expect(result).toMatchObject({
      status: "failed",
      warnings: [CURATED_WARNING],
      requestCount: 1,
      fetchedCount: 0,
    });
    expect(result).not.toHaveProperty("providerDetails");
  });

  test.each<["preview" | "backfill"]>([["preview"], ["backfill"]])(
    "a failed %s keeps the summary too",
    async (type: "preview" | "backfill") => {
      const result: SecurityEventConnectionRunResult =
        await SecurityEventConnectionPoller.executeConnection(
          makeConnection(),
          runOptionsFor(type),
          overridesFor(
            makeFakeConnector({
              fetch: alertsViewFailure({
                warnings: [CURATED_WARNING],
                requestCount: 2,
                fetchedCount: 1,
                details: SUMMARY_DETAILS,
              }),
            }),
          ),
        );

      expect(result).toMatchObject({
        status: "failed",
        warnings: [CURATED_WARNING],
        requestCount: 2,
        fetchedCount: 1,
        providerDetails: SUMMARY_DETAILS,
      });
      expect(findCheck(result, "failure").name).toBe(
        "Read alerts view by detection time",
      );
    },
  );
});

describe("SecurityEventConnectionPoller.executeConnection - queued test with a ConnectorTestResult", () => {
  function resultConnector(
    fake: FakeConnector,
    answer: ConnectorTestResult,
  ): SecurityEventConnector {
    return {
      ...fake.connector,
      testConnection: (
        settings: SecurityConnectorSettings,
        options: ConnectorTestOptions,
      ): Promise<ConnectorTestResult> => {
        fake.testCalls.push({ settings, options });
        return Promise.resolve(answer);
      },
    };
  }

  test("its checks are recorded, it is asked to skip availability, and counts and samples stay off the run", async () => {
    const fake: FakeConnector = makeFakeConnector({});

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "test" },
        {
          connector: resultConnector(fake, {
            checks: [
              check("authentication", "pass"),
              check("rule-detections-read", "pass"),
            ],
            counts: { alertsViewLast24h: 3 },
            samples: [{ id: "de_1", title: "Rule", severity: "High" }],
          }),
          settings: SETTINGS,
        },
      );

    expect(result.status).toBe("success");
    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "authentication:pass",
      "rule-detections-read:pass",
    ]);
    expect(fake.testCalls[0]!.options).toEqual({
      requestTimeoutInMs: POLL_REQUEST_TIMEOUT_IN_MS,
      skipAvailability: true,
    });
    expect(result.samples).toEqual([]);
    expect(result).not.toHaveProperty("counts");
    expect(fake.fetchCalls).toHaveLength(0);
  });

  test("a failing check inside it fails the run, naming that check", async () => {
    const fake: FakeConnector = makeFakeConnector({});

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "test" },
        {
          connector: resultConnector(fake, {
            checks: [
              check("authentication", "fail", "Token exchange refused."),
            ],
          }),
          settings: SETTINGS,
        },
      );

    expect(result.status).toBe("failed");
    expect(result.error).toBe("Check authentication: Token exchange refused.");
    expect(findCheck(result, "failure").name).toBe(
      `Check access to ${DEFINITION.title}`,
    );
  });
});

describe("SecurityEventConnectionPoller.executeConnection - event attribute key", () => {
  test.each<[SecurityEventConnectionRunOptions["type"]]>([
    ["poll"],
    ["preview"],
    ["backfill"],
    ["test"],
  ])(
    "a %s run leaves eventAttributeKey unset, which means the default attribute",
    async (type: SecurityEventConnectionRunOptions["type"]) => {
      const fake: FakeConnector = makeFakeConnector({
        fetch: makeFetchResult([makeEvent("evt-1")]),
        checks: [check("authentication", "pass")],
      });

      const result: SecurityEventConnectionRunResult =
        await SecurityEventConnectionPoller.executeConnection(
          makeConnection(),
          runOptionsFor(type),
          overridesFor(fake),
        );

      expect(result).not.toHaveProperty("eventAttributeKey");
    },
  );

  test("a failed run leaves it unset too", async () => {
    const fake: FakeConnector = makeFakeConnector({ fetch: new Error("boom") });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection(),
        { type: "poll" },
        overridesFor(fake),
      );

    expect(result).not.toHaveProperty("eventAttributeKey");
  });

  test("imported rows carry the connection id under the default attribute, never the legacy Google SecOps one", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")]),
    });

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection(),
      { type: "poll" },
      overridesFor(fake),
    );

    const attributes: JSONObject = insertedRows[0]!["attributes"] as JSONObject;
    expect(SECURITY_CONNECTION_ID_ATTRIBUTE).toBe(
      "oneuptime.security_connection.id",
    );
    expect(attributes[SECURITY_CONNECTION_ID_ATTRIBUTE]).toBe(
      CONNECTION_ID.toString(),
    );
    expect(attributes).not.toHaveProperty(
      LEGACY_GOOGLE_SECOPS_CONNECTION_ID_ATTRIBUTE,
    );
  });
});

/*
 * Google SecOps through the shared loop with a fake connector: the catalog
 * supplies the one-minute overlap, the "detection" record name and the
 * Google / Google SecOps names that are the dedupe scope and the telemetry
 * service, so connections carried over from the retired poller recognize
 * what they already imported.
 */
describe("SecurityEventConnectionPoller - Google SecOps connections", () => {
  const GOOGLE: SecurityEventConnectorDefinition =
    getSecurityEventConnectorDefinition(
      SecurityEventConnectorProvider.GoogleSecOps,
    )!;
  const GOOGLE_SETTINGS: SecurityConnectorSettings = {
    provider: SecurityEventConnectorProvider.GoogleSecOps,
    config: {
      region: "us",
      instanceResourceName: "projects/acme/locations/us/instances/i",
    },
    secrets: { serviceAccountJson: '{"client_email":"poller@acme"}' },
    // Detections selected under Data to import.
    alertingOnly: false,
  };

  function googleConnection(
    overrides: Partial<SecurityEventConnection> = {},
  ): SecurityEventConnection {
    return makeConnection({
      name: "Google SecOps production",
      provider: SecurityEventConnectorProvider.GoogleSecOps,
      config: GOOGLE_SETTINGS.config,
      secrets: JSON.stringify(GOOGLE_SETTINGS.secrets),
      alertingOnly: false,
      ...overrides,
    });
  }

  function googleOverrides(fake: FakeConnector): PollerOverrides {
    return {
      connector: withBudget(fake, {
        maxRequests: 36,
        maxEvents: 36000,
        maxDurationMs: 240000,
      }),
      settings: GOOGLE_SETTINGS,
    };
  }

  test("a scheduled poll reads from one minute before the cursor and imports detections under Google / Google SecOps", async () => {
    const cursor: Date = new Date(Date.now() - 10 * MINUTE_MS);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("de_1"), makeEvent("de_2")], {
        checks: PASS_CHECKS,
        details: PROVIDER_DETAILS,
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        googleConnection({
          cursor: cursor.toISOString(),
          pollIntervalInMinutes: 5,
        }),
        { type: "poll" },
        googleOverrides(fake),
      );

    expect(GOOGLE.cursorOverlapInMinutes).toBe(1);
    const call: FakeConnector["fetchCalls"][number] = fake.fetchCalls[0]!;
    expect(call.window.startTime.toISOString()).toBe(
      new Date(cursor.getTime() - MINUTE_MS).toISOString(),
    );
    expect(call.settings.alertingOnly).toBe(false);
    expect(call.options).toEqual({
      maxRequests: 36,
      maxEvents: 36000,
      maxDurationMs: 240000,
      requestTimeoutInMs: POLL_REQUEST_TIMEOUT_IN_MS,
      sampleLimit: MAX_DIAGNOSTIC_SAMPLES,
      purpose: "poll",
      pollIntervalInMinutes: 5,
    });

    expect(result.status).toBe("success");
    expect(result.provider).toBe(SecurityEventConnectorProvider.GoogleSecOps);
    expect(result.providerDetails).toEqual(PROVIDER_DETAILS);
    expect(findCheck(result, "read").name).toBe(
      "Read detections from Google SecOps",
    );
    expect(dedupeCalls[0]).toEqual(
      expect.objectContaining({
        vendorName: "Google",
        productName: "Google SecOps",
      }),
    );
    expect(OTelIngestService.telemetryServiceFromName).toHaveBeenCalledWith({
      serviceName: "Google SecOps",
      projectId: PROJECT_ID,
    });
    expect(insertedRows).toHaveLength(2);
    expect(insertedRows[0]!["vendorName"]).toBe("Google");
    expect(insertedRows[0]!["productName"]).toBe("Google SecOps");
    const attributes: JSONObject = insertedRows[0]!["attributes"] as JSONObject;
    expect(attributes[SECURITY_CONNECTION_ID_ATTRIBUTE]).toBe(
      CONNECTION_ID.toString(),
    );
    expect(attributes["oneuptime.security_connection.provider"]).toBe(
      "google-secops",
    );
    expect(updateCall().data["cursor"]).toBe(result.windowEnd);
  });

  test("a detection already imported by the retired poller counts as a duplicate, not a new row", async () => {
    existingUids = new Set(["de_1"]);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("de_1"), makeEvent("de_2")]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        googleConnection(),
        { type: "poll" },
        googleOverrides(fake),
      );

    expect(result.duplicateCount).toBe(1);
    expect(result.ingestedCount).toBe(1);
    expect(dedupeCalls[0]!.vendorName).toBe("Google");
    expect(dedupeCalls[0]!.productName).toBe("Google SecOps");
  });

  test("a preview tells the connector it is a preview, so it can also read by detection time", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("de_1")], {
        details: { ...PROVIDER_DETAILS, basis: "detection-time" },
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        googleConnection(),
        historicalRun("preview"),
        googleOverrides(fake),
      );

    expect(fake.fetchCalls[0]!.options.purpose).toBe("preview");
    expect(result.providerDetails).toEqual({
      ...PROVIDER_DETAILS,
      basis: "detection-time",
    });
    expect(SecurityEventService.insertJsonRows).not.toHaveBeenCalled();
  });

  test("a budget-stopped Google SecOps read is partial with a warning summary and narrows the next window", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("de_1")], {
        complete: false,
        requestCount: 16,
        warnings: [
          "The alerts view was stopped by the request budget after 16 requests.",
        ],
        checks: [
          check("rule-detections-read", "pass"),
          check(
            "alerts-view-read",
            "warn",
            "Stopped by the request budget after 16 requests.",
          ),
        ],
      }),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        googleConnection({
          cursor: new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS).toISOString(),
        }),
        { type: "poll" },
        googleOverrides(fake),
      );

    expect(result.status).toBe("partial");
    expect(checkKeysAndStatuses(result)).toEqual([
      "configuration:pass",
      "rule-detections-read:pass",
      "alerts-view-read:warn",
      "read:warn",
      "import:pass",
    ]);
    expect(result.nextChunkMinutes).toBe(MAX_CHUNK_MINUTES / 2);
    expect("cursor" in updateCall().data).toBe(false);
  });

  test("a Google SecOps timeout halves the chunk like any other provider's (accepted when it moved into the framework)", async () => {
    const fake: FakeConnector = makeFakeConnector({
      fetch: new Error(
        "Google SecOps token exchange timed out after 60 seconds with no response.",
      ),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        googleConnection({
          cursor: new Date(Date.now() - 3 * 24 * 60 * MINUTE_MS).toISOString(),
        }),
        { type: "poll" },
        googleOverrides(fake),
      );

    expect(result.status).toBe("failed");
    expect(result.nextChunkMinutes).toBe(MAX_CHUNK_MINUTES / 2);
    expect(result.warnings).toContain(
      `The source did not answer in time for this window; the next poll reads a ${MAX_CHUNK_MINUTES / 2} minute window from the same starting point.`,
    );
    expect(findCheck(result, "failure").name).toBe(
      "Read detections from Google SecOps",
    );
  });
});

/*
 * A product another way stores too - Microsoft Entra ID, which "Your logs"
 * reads from Azure's export - is looked up and inserted under the
 * product's own lock, the one Your logs takes around the same records
 * (SecurityEventStoreOnce), so a record both read is stored once. Other
 * products keep the one source lock they had.
 */
describe("SecurityEventConnectionPoller.executeConnection - records another way stores too", () => {
  const ENTRA: SecurityEventConnectorProvider =
    SecurityEventConnectorProvider.MicrosoftEntraId;
  const ENTRA_SETTINGS: SecurityConnectorSettings = {
    provider: ENTRA,
    config: {
      tenantId: "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c",
      clientId: "00001111-aaaa-2222-bbbb-3333cccc4444",
    },
    secrets: { clientSecret: "entra-secret-synthetic" },
    alertingOnly: false,
  };

  function entraOverrides(fake: FakeConnector): PollerOverrides {
    return {
      connector: { ...fake.connector, provider: ENTRA },
      settings: ENTRA_SETTINGS,
    };
  }

  function recordOrder(): Array<string> {
    const order: Array<string> = [];

    getJestSpyOn(Semaphore, "lock").mockImplementation((async (data: {
      namespace: string;
    }) => {
      order.push(`lock:${data.namespace}`);
      return { namespace: data.namespace };
    }) as never);
    getJestSpyOn(Semaphore, "release").mockImplementation((async (mutex: {
      namespace: string;
    }) => {
      order.push(`release:${mutex.namespace}`);
    }) as never);
    getJestSpyOn(
      SecurityEventDedupe,
      "findExistingEventUids",
    ).mockImplementation((async () => {
      order.push("look-up");
      return existingUids;
    }) as never);
    getJestSpyOn(SecurityEventService, "insertJsonRows").mockImplementation(
      (async (rows: Array<JSONObject>) => {
        order.push("insert");
        insertedRows.push(...rows);
      }) as never,
    );

    return order;
  }

  test("an Entra ID poll looks up and inserts under the product's lock, inside its source lock", async () => {
    const order: Array<string> = recordOrder();
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("entra:signin:1")]),
    });

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection({ provider: ENTRA, name: "Contoso Entra" }),
      { type: "poll" },
      entraOverrides(fake),
    );

    expect(order).toEqual([
      `lock:${SECURITY_EVENT_SOURCE_LOCK_NAMESPACE}`,
      `lock:${SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE}`,
      "look-up",
      "insert",
      `release:${SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE}`,
      `release:${SECURITY_EVENT_SOURCE_LOCK_NAMESPACE}`,
    ]);
    expect(Semaphore.lock).toHaveBeenCalledWith(
      expect.objectContaining({
        namespace: SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE,
        key: `${PROJECT_ID.toString()}:${ENTRA}`,
      }),
    );
    expect(insertedRows).toHaveLength(1);
  });

  test("a record Your logs stored first is a duplicate, not stored again", async () => {
    recordOrder();
    existingUids = new Set(["entra:signin:1"]);
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([
        makeEvent("entra:signin:1"),
        makeEvent("entra:signin:2"),
      ]),
    });

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ provider: ENTRA, name: "Contoso Entra" }),
        { type: "poll" },
        entraOverrides(fake),
      );

    expect(
      insertedRows.map((row: JSONObject): unknown => {
        return row["eventUid"];
      }),
    ).toEqual(["entra:signin:2"]);
    expect(result.duplicateCount).toBe(1);
  });

  test("a poll of a product only its connection stores takes no product lock", async () => {
    const order: Array<string> = recordOrder();
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("evt-1")]),
    });

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection(),
      { type: "poll" },
      overridesFor(fake),
    );

    expect(order).toEqual([
      `lock:${SECURITY_EVENT_SOURCE_LOCK_NAMESPACE}`,
      "look-up",
      "insert",
      `release:${SECURITY_EVENT_SOURCE_LOCK_NAMESPACE}`,
    ]);
  });

  test("an Entra ID poll that cannot take the product lock still stores, looked up first", async () => {
    const order: Array<string> = [];

    getJestSpyOn(Semaphore, "lock").mockImplementation((async (data: {
      namespace: string;
    }) => {
      if (data.namespace === SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE) {
        throw new Error("lock busy");
      }

      order.push(`lock:${data.namespace}`);
      return { namespace: data.namespace };
    }) as never);
    getJestSpyOn(
      SecurityEventDedupe,
      "findExistingEventUids",
    ).mockImplementation((async () => {
      order.push("look-up");
      return new Set<string>();
    }) as never);
    getJestSpyOn(SecurityEventService, "insertJsonRows").mockImplementation(
      (async (rows: Array<JSONObject>) => {
        order.push("insert");
        insertedRows.push(...rows);
      }) as never,
    );
    const fake: FakeConnector = makeFakeConnector({
      fetch: makeFetchResult([makeEvent("entra:signin:1")]),
    });

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection({ provider: ENTRA, name: "Contoso Entra" }),
      { type: "poll" },
      entraOverrides(fake),
    );

    expect(order).toEqual([
      `lock:${SECURITY_EVENT_SOURCE_LOCK_NAMESPACE}`,
      "look-up",
      "insert",
    ]);
    expect(insertedRows).toHaveLength(1);
  });
});
