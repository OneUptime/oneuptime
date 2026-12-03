import SecurityEventConnection from "../../../../../Models/DatabaseModels/SecurityEventConnection";
import Semaphore from "../../../../../Server/Infrastructure/Semaphore";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "../../../../../Server/Services/OpenTelemetryIngestService";
import SecurityEventConnectionService from "../../../../../Server/Services/SecurityEventConnectionService";
import SecurityEventService from "../../../../../Server/Services/SecurityEventService";
import logger from "../../../../../Server/Utils/Logger";
import SecurityConnectionCases from "../../../../../Server/Utils/SecurityCase/SecurityConnectionCases";
import SecurityEventConnectionPoller, {
  LATE_SWEEP_CHECK_KEY,
  LATE_SWEEP_CHECK_NAME,
  MAX_CHUNK_MINUTES,
  MAX_EVENTS_PER_RUN,
  MAX_FETCH_REQUESTS,
  PollWindow,
} from "../../../../../Server/Utils/SecurityEvent/Connectors/SecurityEventConnectionPoller";
import {
  ConnectorFetchOptions,
  ConnectorFetchResult,
  ConnectorFetchWindow,
  SecurityConnectorSettings,
  SecurityEventConnector,
  attachConnectorFetchSummary,
} from "../../../../../Server/Utils/SecurityEvent/Connectors/Types";
import RealTimeDetections from "../../../../../Server/Utils/SecurityEvent/RealTime/RealTimeDetections";
import SecurityEventDedupe from "../../../../../Server/Utils/SecurityEvent/SecurityEventDedupe";
import ThreatIntelEnricher from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import OneUptimeDate from "../../../../../Types/Date";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { SecurityConnectorCheck } from "../../../../../Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import { SecurityEventConnectionRunResult } from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import {
  SecurityEventConnectorDefinition,
  SecurityEventConnectorLateSweep,
  getSecurityEventConnectorDefinition,
} from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider, {
  AllSecurityEventConnectorProviders,
} from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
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
 * THE LATE SWEEP (#12365): a provider that makes a few records readable
 * long after their creation time keeps its per-poll overlap short and, once
 * every lateSweep.everyMinutes, has one poll read the stretch before its
 * window again. Pinned here, against a scripted connector: which polls
 * sweep and how far back, that a sweep reads with what the window left of
 * the budget, imports what it finds once, and never holds, moves or fails
 * the poll - and that what a sweep covers is the lateness it promises.
 * GoogleWorkspacePolling.test.ts drives the real Google Workspace connector.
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

const MINUTE_IN_MS: number = 60 * 1000;
const HOUR_IN_MS: number = 60 * MINUTE_IN_MS;
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CONNECTION_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
// Google Workspace sweeps; Okta does not.
const SWEEPING: SecurityEventConnectorProvider =
  SecurityEventConnectorProvider.GoogleWorkspace;
const NOT_SWEEPING: SecurityEventConnectorProvider =
  SecurityEventConnectorProvider.OktaSystemLog;
const SWEEP: SecurityEventConnectorLateSweep =
  getSecurityEventConnectorDefinition(SWEEPING)!.lateSweep!;
const OVERLAP_IN_MINUTES: number =
  getSecurityEventConnectorDefinition(SWEEPING)!.cursorOverlapInMinutes;
const SETTINGS: SecurityConnectorSettings = {
  provider: SWEEPING,
  config: { adminEmail: "admin@example.com" },
  secrets: { serviceAccountJson: "{}" },
  alertingOnly: false,
};

function makeConnection(
  overrides: Partial<SecurityEventConnection> = {},
): SecurityEventConnection {
  const connection: SecurityEventConnection = new SecurityEventConnection();
  connection._id = CONNECTION_ID.toString();
  connection.projectId = PROJECT_ID;
  connection.name = "Workspace";
  connection.provider = SWEEPING;
  connection.pollIntervalInMinutes = 5;
  connection.isEnabled = true;
  Object.assign(connection, overrides);
  return connection;
}

function makeEvent(eventUid: string, time: Date): NormalizedSecurityEvent {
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
    message: `Sign-in ${eventUid}`,
    vendorName: "",
    productName: "",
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
    observables: [],
    attributes: {},
  };
}

function fetchResult(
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
    samples: [],
    ...overrides,
  };
}

interface FetchCall {
  window: ConnectorFetchWindow;
  options: ConnectorFetchOptions;
}

// A connector that answers each fetch from a script, in order, and records the calls.
function scriptedConnector(
  answers: Array<ConnectorFetchResult | Error>,
  provider: SecurityEventConnectorProvider = SWEEPING,
): { connector: SecurityEventConnector; calls: Array<FetchCall> } {
  const calls: Array<FetchCall> = [];

  return {
    calls,
    connector: {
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
        calls.push({ window, options });
        const answer: ConnectorFetchResult | Error | undefined =
          answers.shift();

        if (answer instanceof Error) {
          return Promise.reject(answer);
        }

        return Promise.resolve(answer || fetchResult([]));
      },
    },
  };
}

function lateSweepCheck(
  result: SecurityEventConnectionRunResult,
): SecurityConnectorCheck | undefined {
  return result.checks.find((check: SecurityConnectorCheck): boolean => {
    return check.key === LATE_SWEEP_CHECK_KEY;
  });
}

function windowOf(
  provider: SecurityEventConnectorProvider,
  cursor: string | undefined,
  now: string,
  lastPollResult?: JSONObject | undefined,
): PollWindow {
  return SecurityEventConnectionPoller.getWindow(
    makeConnection({
      provider,
      ...(cursor ? { cursor } : {}),
      ...(lastPollResult ? { lastPollResult } : {}),
    }),
    { type: "poll" },
    new Date(now),
  );
}

let stored: Set<string>;
let inserted: Array<JSONObject>;
let written: Array<JSONObject>;
let clock: Date;

beforeEach(() => {
  stored = new Set();
  inserted = [];
  written = [];
  clock = new Date("2026-11-02T12:03:00.000Z");

  getJestSpyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
    return new Date(clock.getTime());
  });
  getJestSpyOn(Semaphore, "lock").mockResolvedValue({});
  getJestSpyOn(Semaphore, "release").mockResolvedValue(undefined);
  getJestSpyOn(SecurityEventDedupe, "findExistingEventUids").mockImplementation(
    ((query: { ids: Array<string> }): Promise<Set<string>> => {
      return Promise.resolve(
        new Set(
          query.ids.filter((id: string): boolean => {
            return stored.has(id);
          }),
        ),
      );
    }) as never,
  );
  getJestSpyOn(SecurityEventService, "insertJsonRows").mockImplementation(((
    rows: Array<JSONObject>,
  ): Promise<void> => {
    for (const row of rows) {
      stored.add(row["eventUid"] as string);
    }
    inserted.push(...rows);
    return Promise.resolve();
  }) as never);
  getJestSpyOn(OTelIngestService, "telemetryServiceFromName").mockResolvedValue(
    {
      serviceName: "Google Workspace",
      primaryEntityId: new ObjectID("33333333-3333-4333-8333-333333333333"),
      primaryEntityType: ServiceType.OpenTelemetry,
      dataRententionInDays: 15,
      serviceRetentionConfig: null,
      serviceRetentionInDays: null,
      projectRetentionConfig: null,
      projectRetentionInDays: 15,
    } as TelemetryServiceMetadata as never,
  );
  getJestSpyOn(ThreatIntelEnricher, "enrichNormalizedEvents").mockResolvedValue(
    { eventsMatched: 0 } as never,
  );
  getJestSpyOn(RealTimeDetections, "screen").mockResolvedValue(0 as never);
  getJestSpyOn(
    SecurityConnectionCases,
    "recordImportedAlerts",
  ).mockResolvedValue(undefined as never);
  getJestSpyOn(
    SecurityEventConnectionService,
    "updateOneById",
  ).mockImplementation(((update: { data: JSONObject }): Promise<void> => {
    written.push(update.data);
    return Promise.resolve();
  }) as never);
  getJestSpyOn(logger, "warn").mockImplementation((() => {
    return undefined;
  }) as never);
  getJestSpyOn(logger, "info").mockImplementation((() => {
    return undefined;
  }) as never);
  getJestSpyOn(logger, "error").mockImplementation((() => {
    return undefined;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("which polls sweep, and how far back (getLateSweepWindow)", () => {
  test("Google Workspace re-reads every 5 minutes before its cursor, and sweeps the 3 hours before it once an hour", () => {
    expect(OVERLAP_IN_MINUTES).toBe(5);
    expect(SWEEP).toEqual({ everyMinutes: 60, lookBackMinutes: 180 });
    expect(
      getSecurityEventConnectorDefinition(NOT_SWEEPING)!.lateSweep,
    ).toBeUndefined();
  });

  test("every provider's sweep comes round in whole minutes, reads further back than its overlap and its beat, and never past a day", () => {
    for (const provider of AllSecurityEventConnectorProviders) {
      const definition: SecurityEventConnectorDefinition =
        getSecurityEventConnectorDefinition(provider)!;
      const sweep: SecurityEventConnectorLateSweep | undefined =
        definition.lateSweep;

      if (!sweep) {
        continue;
      }

      expect({
        provider,
        everyMinutesWhole:
          Number.isInteger(sweep.everyMinutes) && sweep.everyMinutes > 0,
        lookBackMinutesWhole: Number.isInteger(sweep.lookBackMinutes),
        /*
         * What a sweep covers past the overlap: lateness up to lookBack
         * less everyMinutes. Nothing, unless it reaches past both.
         */
        coversPastTheOverlap:
          sweep.lookBackMinutes - sweep.everyMinutes >
          definition.cursorOverlapInMinutes,
        withinADay: sweep.lookBackMinutes <= MAX_CHUNK_MINUTES,
      }).toEqual({
        provider,
        everyMinutesWhole: true,
        lookBackMinutesWhole: true,
        coversPastTheOverlap: true,
        withinADay: true,
      });
    }
  });

  test("the poll whose new ground takes in an hour's start sweeps, from 3 hours before its cursor to where its window starts", () => {
    // 11:58 to 12:03 takes in 12:00.
    const sweeping: PollWindow = windowOf(
      SWEEPING,
      "2026-11-02T11:58:00.000Z",
      "2026-11-02T12:03:00.000Z",
    );

    expect(sweeping.startTime.toISOString()).toBe("2026-11-02T11:53:00.000Z");
    expect(sweeping.lateSweep).toEqual({
      startTime: new Date("2026-11-02T08:58:00.000Z"),
      endTime: new Date("2026-11-02T11:53:00.000Z"),
    });

    // The next poll, 12:03 to 12:08, takes in none.
    expect(
      windowOf(SWEEPING, "2026-11-02T12:03:00.000Z", "2026-11-02T12:08:00.000Z")
        .lateSweep,
    ).toBeUndefined();

    // A poll that ends on the hour leaves it to the next one, which sweeps.
    expect(
      windowOf(SWEEPING, "2026-11-02T11:55:00.000Z", "2026-11-02T12:00:00.000Z")
        .lateSweep,
    ).toBeUndefined();
    expect(
      windowOf(SWEEPING, "2026-11-02T12:00:00.000Z", "2026-11-02T12:05:00.000Z")
        .lateSweep,
    ).toEqual({
      startTime: new Date("2026-11-02T09:00:00.000Z"),
      endTime: new Date("2026-11-02T11:55:00.000Z"),
    });
  });

  test("a day of polls sweeps 24 times, once an hour, whatever the poll interval", () => {
    for (const intervalInMinutes of [1, 5, 15, 60]) {
      let cursor: number = new Date("2026-11-02T00:01:00.000Z").getTime();
      let sweeps: number = 0;

      for (
        let now: number = cursor + intervalInMinutes * MINUTE_IN_MS;
        now <= new Date("2026-11-03T00:01:00.000Z").getTime();
        now += intervalInMinutes * MINUTE_IN_MS
      ) {
        if (
          windowOf(
            SWEEPING,
            new Date(cursor).toISOString(),
            new Date(now).toISOString(),
          ).lateSweep
        ) {
          sweeps++;
        }

        cursor = now;
      }

      expect({ intervalInMinutes, sweeps }).toEqual({
        intervalInMinutes,
        sweeps: 24,
      });
    }
  });

  test("a first poll, one catching up, one clamped to a forced advance's floor, a preview, a backfill and a provider without a sweep never sweep", () => {
    // A first poll looks back a day already.
    expect(
      windowOf(SWEEPING, undefined, "2026-11-02T12:03:00.000Z").lateSweep,
    ).toBeUndefined();

    // Catching up in an hour's chunks: the window ends before now.
    const catchingUp: PollWindow = windowOf(
      SWEEPING,
      "2026-11-02T08:58:00.000Z",
      "2026-11-02T12:03:00.000Z",
      { nextChunkMinutes: 62 },
    );

    expect(catchingUp.endTime.toISOString()).toBe("2026-11-02T10:00:00.000Z");
    expect(catchingUp.lateSweep).toBeUndefined();

    // A forced advance moved past 11:59; the window starts at that floor.
    const clamped: PollWindow = windowOf(
      SWEEPING,
      "2026-11-02T11:59:00.000Z",
      "2026-11-02T12:03:00.000Z",
      { overlapFloor: "2026-11-02T11:59:00.000Z" },
    );

    expect(clamped.overlapFloor?.toISOString()).toBe(
      "2026-11-02T11:59:00.000Z",
    );
    expect(clamped.lateSweep).toBeUndefined();

    for (const type of ["preview", "backfill"] as const) {
      expect(
        SecurityEventConnectionPoller.getWindow(
          makeConnection({ cursor: "2026-11-02T11:58:00.000Z" }),
          {
            type,
            startTime: "2026-11-02T11:00:00.000Z",
            endTime: "2026-11-02T12:03:00.000Z",
          },
          new Date("2026-11-02T12:03:00.000Z"),
        ).lateSweep,
      ).toBeUndefined();
    }

    expect(
      windowOf(
        NOT_SWEEPING,
        "2026-11-02T11:58:00.000Z",
        "2026-11-02T12:03:00.000Z",
      ).lateSweep,
    ).toBeUndefined();
  });

  test("a record made readable up to 2 hours late is read by the first sweep after, within the hour; every 5 minute poll over two days", () => {
    const start: number = new Date("2026-11-02T00:00:00.000Z").getTime();
    const polls: Array<{ at: number; window: PollWindow }> = [];

    for (
      let now: number = start + 5 * MINUTE_IN_MS;
      now <= start + 48 * HOUR_IN_MS;
      now += 5 * MINUTE_IN_MS
    ) {
      polls.push({
        at: now,
        window: windowOf(
          SWEEPING,
          new Date(now - 5 * MINUTE_IN_MS).toISOString(),
          new Date(now).toISOString(),
        ),
      });
    }

    const reads: (
      window: { startTime: Date; endTime: Date } | undefined,
      createdAt: number,
    ) => boolean = (
      window: { startTime: Date; endTime: Date } | undefined,
      createdAt: number,
    ): boolean => {
      return (
        window !== undefined &&
        createdAt >= window.startTime.getTime() &&
        createdAt < window.endTime.getTime()
      );
    };

    // Every minute of a day, made readable from 6 to 120 minutes late.
    for (
      let createdAt: number = start + 3 * HOUR_IN_MS;
      createdAt < start + 27 * HOUR_IN_MS;
      createdAt += 7 * MINUTE_IN_MS
    ) {
      for (const lateInMinutes of [6, 20, 45, 60, 61, 90, 119, 120]) {
        const readableAt: number = createdAt + lateInMinutes * MINUTE_IN_MS;
        const readBy: { at: number; window: PollWindow } | undefined =
          polls.find((poll: { at: number; window: PollWindow }): boolean => {
            return (
              poll.at >= readableAt &&
              (reads(poll.window, createdAt) ||
                reads(poll.window.lateSweep, createdAt))
            );
          });

        expect({
          createdAt: new Date(createdAt).toISOString(),
          lateInMinutes,
          readWithinTheHour:
            readBy !== undefined &&
            readBy.at - readableAt <=
              SWEEP.everyMinutes * MINUTE_IN_MS + 5 * MINUTE_IN_MS,
        }).toEqual({
          createdAt: new Date(createdAt).toISOString(),
          lateInMinutes,
          readWithinTheHour: true,
        });
      }
    }
  });
});

describe("a poll that sweeps", () => {
  const CURSOR: string = "2026-11-02T11:58:00.000Z";

  test("reads the stretch again after its window, with what the window left of the budget, and imports what was made readable late once", async () => {
    const window: PollWindow = windowOf(SWEEPING, CURSOR, clock.toISOString());
    const late: NormalizedSecurityEvent = makeEvent(
      "late-sign-in",
      new Date("2026-11-02T10:30:00.000Z"),
    );
    const before: NormalizedSecurityEvent = makeEvent(
      "imported-before",
      new Date("2026-11-02T10:00:00.000Z"),
    );

    stored.add(before.eventUid);

    const { connector, calls } = scriptedConnector([
      fetchResult(
        [
          makeEvent("new-1", new Date("2026-11-02T12:00:00.000Z")),
          makeEvent("new-2", new Date("2026-11-02T12:01:00.000Z")),
        ],
        { requestCount: 3 },
      ),
      fetchResult([late, before], { requestCount: 2 }),
    ]);

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: CURSOR }),
        { type: "poll" },
        { connector, settings: SETTINGS },
      );

    expect(calls).toHaveLength(2);
    expect(calls[0]!.window).toEqual({
      startTime: window.startTime,
      endTime: window.endTime,
    });
    expect(calls[0]!.options.purpose).toBe("poll");
    expect(calls[1]!.window).toEqual(window.lateSweep);
    expect(calls[1]!.options).toMatchObject({
      purpose: "lateSweep",
      // The poller's single-list defaults, less what the window took.
      maxRequests: MAX_FETCH_REQUESTS - 3,
      maxEvents: MAX_EVENTS_PER_RUN - 2,
      sampleLimit: 0,
    });

    expect(
      inserted
        .map((row: JSONObject): string => {
          return row["eventUid"] as string;
        })
        .sort(),
    ).toEqual(["late-sign-in", "new-1", "new-2"]);
    expect(result).toMatchObject({
      status: "success",
      complete: true,
      ingestedCount: 3,
      duplicateCount: 1,
      fetchedCount: 4,
      requestCount: 5,
      eventTimeStart: "2026-11-02T10:30:00.000Z",
      eventTimeEnd: "2026-11-02T12:01:00.000Z",
      lateSweep: {
        windowStart: "2026-11-02T08:58:00.000Z",
        windowEnd: "2026-11-02T11:53:00.000Z",
        fetchedCount: 2,
        ingestedCount: 1,
        duplicateCount: 1,
        requestCount: 2,
        complete: true,
      },
    });
    expect(lateSweepCheck(result)).toMatchObject({
      name: LATE_SWEEP_CHECK_NAME,
      status: "pass",
      message:
        "Read the audit events from 2026-11-02T08:58:00.000Z to 2026-11-02T11:53:00.000Z again, for ones Google Workspace made readable late: 2 read, 1 imported, 1 imported before.",
    });

    // What the sweep imports is screened for cases as the window's records are.
    const casesCalls: Array<Array<unknown>> = (
      SecurityConnectionCases.recordImportedAlerts as unknown as jest.Mock
    ).mock.calls;

    expect(
      casesCalls.map((call: Array<unknown>): Array<string> => {
        return (
          call[0] as { events: Array<NormalizedSecurityEvent> }
        ).events.map((event: NormalizedSecurityEvent): string => {
          return event.eventUid;
        });
      }),
    ).toEqual([["new-1", "new-2"], ["late-sign-in"]]);

    // The cursor moves as the window says; the sweep moves nothing.
    expect(written).toHaveLength(1);
    expect(written[0]).toMatchObject({
      cursor: "2026-11-02T12:03:00.000Z",
      lastError: null,
    });
  });

  test("a sweep that fails is a warning: the window is imported, the cursor moves, and the poll succeeds", async () => {
    const { connector, calls } = scriptedConnector([
      fetchResult([makeEvent("new-1", new Date("2026-11-02T12:00:00.000Z"))]),
      // What it read before failing still counts against Google's quota.
      attachConnectorFetchSummary(
        new Error("Google answered 503 Service Unavailable."),
        { warnings: [], requestCount: 4, fetchedCount: 150 },
      ),
    ]);

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: CURSOR }),
        { type: "poll" },
        { connector, settings: SETTINGS },
      );

    expect(calls).toHaveLength(2);
    expect(result.status).toBe("success");
    expect(result.complete).toBe(true);
    expect(result.ingestedCount).toBe(1);
    expect(result.lateSweep).toMatchObject({
      complete: false,
      error: "Google answered 503 Service Unavailable.",
      requestCount: 4,
      fetchedCount: 150,
      ingestedCount: 0,
    });
    expect(result.requestCount).toBe(5);
    expect(result.fetchedCount).toBe(151);
    expect(lateSweepCheck(result)).toMatchObject({ status: "warn" });
    expect(result.warnings).toContain(
      "The audit events from 2026-11-02T08:58:00.000Z to 2026-11-02T11:53:00.000Z were not read again for ones made readable late: Google answered 503 Service Unavailable. The window itself was read and imported.",
    );
    expect(written[0]).toMatchObject({
      cursor: "2026-11-02T12:03:00.000Z",
      lastError: null,
    });
  });

  test("a sweep a bound stops says so, and holds nothing", async () => {
    const { connector } = scriptedConnector([
      fetchResult([]),
      fetchResult([makeEvent("late-1", new Date("2026-11-02T11:00:00.000Z"))], {
        complete: false,
        warnings: ["Stopped reading sign-in activity after 1000 activities."],
      }),
    ]);

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: CURSOR }),
        { type: "poll" },
        { connector, settings: SETTINGS },
      );

    expect(result.complete).toBe(true);
    expect(result.ingestedCount).toBe(1);
    expect(result.lateSweep!.complete).toBe(false);
    expect(lateSweepCheck(result)!.status).toBe("warn");
    expect(lateSweepCheck(result)!.message).toBe(
      "Read the audit events from 2026-11-02T08:58:00.000Z to 2026-11-02T11:53:00.000Z again, for ones Google Workspace made readable late: 1 read, 1 imported, 0 imported before. The sweep stopped before reading all of it; the warnings say why.",
    );
    expect(result.warnings).toContain(
      "Late sweep: Stopped reading sign-in activity after 1000 activities.",
    );
    expect(written[0]).toMatchObject({
      cursor: "2026-11-02T12:03:00.000Z",
      lastError: null,
    });
  });

  test("a window that took the whole budget skips the sweep, and says so", async () => {
    const { connector, calls } = scriptedConnector([
      fetchResult([], { requestCount: MAX_FETCH_REQUESTS }),
    ]);

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: CURSOR }),
        { type: "poll" },
        { connector, settings: SETTINGS },
      );

    expect(calls).toHaveLength(1);
    expect(result.lateSweep).toMatchObject({
      requestCount: 0,
      complete: false,
    });
    expect(lateSweepCheck(result)).toMatchObject({
      status: "warn",
      message:
        "The window took this poll's whole budget, so the audit events from 2026-11-02T08:58:00.000Z to 2026-11-02T11:53:00.000Z were not read again for ones made readable late.",
    });
    expect(written[0]).toMatchObject({ cursor: "2026-11-02T12:03:00.000Z" });
  });

  test("a poll that does not sweep, a failed window and a provider without a sweep read their window once", async () => {
    const quiet: {
      connector: SecurityEventConnector;
      calls: Array<FetchCall>;
    } = scriptedConnector([fetchResult([])]);

    clock = new Date("2026-11-02T12:08:00.000Z");
    const notSweeping: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: "2026-11-02T12:03:00.000Z" }),
        { type: "poll" },
        { connector: quiet.connector, settings: SETTINGS },
      );

    expect(quiet.calls).toHaveLength(1);
    expect(notSweeping.lateSweep).toBeUndefined();
    expect(lateSweepCheck(notSweeping)).toBeUndefined();

    clock = new Date("2026-11-02T12:03:00.000Z");
    const failing: {
      connector: SecurityEventConnector;
      calls: Array<FetchCall>;
    } = scriptedConnector([new Error("Google answered 500.")]);
    const failed: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ cursor: CURSOR }),
        { type: "poll" },
        { connector: failing.connector, settings: SETTINGS },
      );

    expect(failing.calls).toHaveLength(1);
    expect(failed.status).toBe("failed");
    expect(failed.lateSweep).toBeUndefined();

    const okta: { connector: SecurityEventConnector; calls: Array<FetchCall> } =
      scriptedConnector([fetchResult([])], NOT_SWEEPING);
    const oktaDefinition: SecurityEventConnectorDefinition =
      getSecurityEventConnectorDefinition(NOT_SWEEPING)!;
    const oktaResult: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        makeConnection({ provider: NOT_SWEEPING, cursor: CURSOR }),
        { type: "poll" },
        {
          connector: okta.connector,
          settings: { ...SETTINGS, provider: oktaDefinition.provider },
        },
      );

    expect(okta.calls).toHaveLength(1);
    expect(oktaResult.lateSweep).toBeUndefined();
  });

  test("a backfill over the same hour reads only the range it was given", async () => {
    const { connector, calls } = scriptedConnector([fetchResult([])]);

    await SecurityEventConnectionPoller.executeConnection(
      makeConnection({ cursor: CURSOR }),
      {
        type: "backfill",
        startTime: "2026-11-02T11:30:00.000Z",
        endTime: "2026-11-02T12:03:00.000Z",
      },
      { connector, settings: SETTINGS },
    );

    expect(calls).toHaveLength(1);
    expect(calls[0]!.options.purpose).toBe("backfill");
  });
});

/*
 * WHAT EACH PROVIDER'S POLLS READ AGAIN (#12570): Okta, Microsoft Entra ID
 * and AWS Security Hub re-read a short overlap on every poll, as long as
 * their providers document most records as late, and the two whose records
 * can be hours late sweep the stretch before it once an hour. Driven here
 * through executeConnection, a day of five minute polls, against a source
 * that answers each fetch with the records created in its window that are
 * readable by then, a record a minute, each made readable as late as the
 * provider says records can be.
 */
describe("what each provider's polls read again", () => {
  interface SourceRecord {
    uid: string;
    createdAt: number;
    readableAt: number;
  }

  interface ProviderCase {
    provider: SecurityEventConnectorProvider;
    overlapInMinutes: number;
    lateSweep: SecurityEventConnectorLateSweep | undefined;
    // How late the provider documents a record can become readable.
    documentedLatenessInMinutes: number;
    // What one steady poll reads, for each record it imports.
    readsPerPollImport: number;
  }

  const CASES: Array<ProviderCase> = [
    {
      // Okta puts a delayed event at up to 10 seconds (release 2018.20).
      provider: SecurityEventConnectorProvider.OktaSystemLog,
      overlapInMinutes: 5,
      lateSweep: undefined,
      documentedLatenessInMinutes: 4,
      readsPerPollImport: 2,
    },
    {
      // Microsoft's slowest sign-in and audit records, up to two hours.
      provider: SecurityEventConnectorProvider.MicrosoftEntraId,
      overlapInMinutes: 10,
      lateSweep: { everyMinutes: 60, lookBackMinutes: 180 },
      documentedLatenessInMinutes: 120,
      readsPerPollImport: 3,
    },
    {
      // A finding's delivery, which EventBridge retries.
      provider: SecurityEventConnectorProvider.AwsSecurityHub,
      overlapInMinutes: 10,
      lateSweep: { everyMinutes: 60, lookBackMinutes: 180 },
      documentedLatenessInMinutes: 120,
      readsPerPollImport: 3,
    },
  ];

  const POLL_MINUTES: number = 5;
  const START: number = new Date("2026-11-02T00:00:00.000Z").getTime();

  // A record a minute from a day before the first poll, each as late as given.
  function recordsOf(
    latenessInMinutes: (minute: number) => number,
  ): Array<SourceRecord> {
    const records: Array<SourceRecord> = [];

    for (let minute: number = -24 * 60; minute < 26 * 60; minute++) {
      const createdAt: number = START + minute * MINUTE_IN_MS + 30 * 1000;

      records.push({
        uid: `record-${minute}`,
        createdAt,
        readableAt: createdAt + latenessInMinutes(minute) * MINUTE_IN_MS,
      });
    }

    return records;
  }

  // A connector over the records: what each fetch's window holds that is readable now.
  function sourceConnector(
    provider: SecurityEventConnectorProvider,
    records: Array<SourceRecord>,
  ): { connector: SecurityEventConnector; calls: Array<FetchCall> } {
    const calls: Array<FetchCall> = [];

    return {
      calls,
      connector: {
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
          calls.push({ window, options });

          return Promise.resolve(
            fetchResult(
              records
                .filter((record: SourceRecord): boolean => {
                  return (
                    record.createdAt >= window.startTime.getTime() &&
                    record.createdAt <= window.endTime.getTime() &&
                    record.readableAt <= clock.getTime()
                  );
                })
                .map((record: SourceRecord): NormalizedSecurityEvent => {
                  return makeEvent(record.uid, new Date(record.createdAt));
                }),
            ),
          );
        },
      },
    };
  }

  // A day of scheduled polls, POLL_MINUTES apart, each from the cursor the last one saved.
  async function pollADay(
    provider: SecurityEventConnectorProvider,
    records: Array<SourceRecord>,
  ): Promise<{
    calls: Array<FetchCall>;
    results: Array<SecurityEventConnectionRunResult>;
    importedAt: Map<string, number>;
  }> {
    const { connector, calls } = sourceConnector(provider, records);
    const results: Array<SecurityEventConnectionRunResult> = [];
    const importedAt: Map<string, number> = new Map();
    const connection: SecurityEventConnection = makeConnection({
      provider,
      cursor: new Date(START).toISOString(),
    });

    for (
      let now: number = START + POLL_MINUTES * MINUTE_IN_MS;
      now <= START + 24 * HOUR_IN_MS;
      now += POLL_MINUTES * MINUTE_IN_MS
    ) {
      clock = new Date(now);
      written = [];

      results.push(
        await SecurityEventConnectionPoller.executeConnection(
          connection,
          { type: "poll" },
          { connector, settings: { ...SETTINGS, provider } },
        ),
      );

      expect(written).toHaveLength(1);
      Object.assign(connection, written[0]);

      for (const uid of importedUids()) {
        if (!importedAt.has(uid)) {
          importedAt.set(uid, now);
        }
      }
    }

    return { calls, results, importedAt };
  }

  function importedUids(): Array<string> {
    return inserted.map((row: JSONObject): string => {
      return row["eventUid"] as string;
    });
  }

  test("the catalog's overlap and sweep are the ones the providers' lateness calls for", () => {
    for (const entry of CASES) {
      const definition: SecurityEventConnectorDefinition =
        getSecurityEventConnectorDefinition(entry.provider)!;

      expect({
        provider: entry.provider,
        overlapInMinutes: definition.cursorOverlapInMinutes,
        lateSweep: definition.lateSweep,
      }).toEqual({
        provider: entry.provider,
        overlapInMinutes: entry.overlapInMinutes,
        lateSweep: entry.lateSweep,
      });
    }
  });

  test.each(CASES)(
    "$provider: a steady poll reads its window $readsPerPollImport times over for what it imports, and a sweep at most once an hour",
    async (entry: ProviderCase) => {
      // Every record readable the moment it is made.
      const { calls, results } = await pollADay(
        entry.provider,
        recordsOf((): number => {
          return 0;
        }),
      );
      const windows: Array<FetchCall> = calls.filter(
        (call: FetchCall): boolean => {
          return call.options.purpose === "poll";
        },
      );
      const sweeps: Array<FetchCall> = calls.filter(
        (call: FetchCall): boolean => {
          return call.options.purpose === "lateSweep";
        },
      );

      expect(windows).toHaveLength(24 * (60 / POLL_MINUTES));
      expect(sweeps).toHaveLength(entry.lateSweep ? 24 : 0);

      // Each poll after the first hour: what its window read, for what it imported.
      for (const result of results.slice(60 / POLL_MINUTES)) {
        const windowRead: number =
          result.fetchedCount - (result.lateSweep?.fetchedCount || 0);
        const windowImported: number =
          result.ingestedCount - (result.lateSweep?.ingestedCount || 0);

        expect(windowImported).toBe(POLL_MINUTES);
        expect(windowRead / windowImported).toBe(entry.readsPerPollImport);
        // A sweep finds nothing new when nothing is late.
        expect(result.lateSweep?.ingestedCount || 0).toBe(0);
      }

      // Every record imported once.
      expect(new Set(importedUids()).size).toBe(importedUids().length);
    },
  );

  test.each(CASES)(
    "$provider: a record readable as late as the provider documents is imported once, within an hour of becoming readable",
    async (entry: ProviderCase) => {
      // Lateness from none to the documented most, minute by minute.
      const lateness: (minute: number) => number = (minute: number): number => {
        return Math.abs(minute) % (entry.documentedLatenessInMinutes + 1);
      };
      const records: Array<SourceRecord> = recordsOf(lateness);
      const { importedAt } = await pollADay(entry.provider, records);
      const imported: Array<string> = importedUids();
      const lastPoll: number = START + 24 * HOUR_IN_MS;

      // Nothing twice.
      expect(new Set(imported).size).toBe(imported.length);

      /*
       * Everything made after the first poll's cursor and readable an hour
       * before the last poll: imported within the hour and the poll after
       * it became readable - on the next poll, where the overlap reaches it.
       */
      const missed: Array<{ uid: string; lateInMinutes: number | null }> = [];

      for (const record of records) {
        if (
          record.createdAt < START ||
          record.readableAt > lastPoll - HOUR_IN_MS
        ) {
          continue;
        }

        const at: number | undefined = importedAt.get(record.uid);

        if (
          at === undefined ||
          at - record.readableAt > HOUR_IN_MS + POLL_MINUTES * MINUTE_IN_MS
        ) {
          missed.push({
            uid: record.uid,
            lateInMinutes:
              at === undefined ? null : (at - record.readableAt) / MINUTE_IN_MS,
          });
        }
      }

      expect(missed).toEqual([]);
    },
  );
});
