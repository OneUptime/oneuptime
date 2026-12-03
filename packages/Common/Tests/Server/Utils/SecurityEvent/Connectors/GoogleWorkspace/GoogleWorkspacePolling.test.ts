import SecurityEventConnection from "../../../../../../Models/DatabaseModels/SecurityEventConnection";
import Semaphore from "../../../../../../Server/Infrastructure/Semaphore";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "../../../../../../Server/Services/OpenTelemetryIngestService";
import SecurityEventConnectionService from "../../../../../../Server/Services/SecurityEventConnectionService";
import SecurityEventService from "../../../../../../Server/Services/SecurityEventService";
import logger from "../../../../../../Server/Utils/Logger";
import SecurityConnectionCases from "../../../../../../Server/Utils/SecurityCase/SecurityConnectionCases";
import GoogleWorkspaceConnector from "../../../../../../Server/Utils/SecurityEvent/Connectors/GoogleWorkspace/GoogleWorkspaceConnector";
import SecurityEventConnectionPoller from "../../../../../../Server/Utils/SecurityEvent/Connectors/SecurityEventConnectionPoller";
import { SecurityConnectorSettings } from "../../../../../../Server/Utils/SecurityEvent/Connectors/Types";
import RealTimeDetections from "../../../../../../Server/Utils/SecurityEvent/RealTime/RealTimeDetections";
import SecurityEventDedupe from "../../../../../../Server/Utils/SecurityEvent/SecurityEventDedupe";
import ThreatIntelEnricher from "../../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import OneUptimeDate from "../../../../../../Types/Date";
import Dictionary from "../../../../../../Types/Dictionary";
import { JSONObject } from "../../../../../../Types/JSON";
import ObjectID from "../../../../../../Types/ObjectID";
import { SecurityEventConnectionRunResult } from "../../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import SecurityEventConnectorProvider from "../../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import ServiceType from "../../../../../../Types/Telemetry/ServiceType";
import { GoogleWorkspaceApplication } from "../../../../../../Utils/SecurityEvent/Connectors/GoogleWorkspaceNormalizer";
import { getJestSpyOn } from "../../../../../Spy";
import { googleWorkspaceActivity } from "../../../../../Utils/SecurityEvent/Connectors/GoogleWorkspaceFixtures";
import {
  FAKE_ADMIN_EMAIL,
  FAKE_SERVICE_ACCOUNT_JSON,
  FakeWorkspace,
  FakeWorkspaceApi,
  createFakeWorkspaceApi,
} from "./GoogleWorkspaceFakeApi";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * NINE HOURS OF GOOGLE WORKSPACE POLLING (#12365): the real connector, a
 * fake Reports API that makes each activity readable only when Google
 * would, and the real poller writing to an in-memory store, polled every
 * five minutes as the scheduler does. A two hour overlap on every poll read
 * 25 times what a five minute poll imports (here 12,831 activities read
 * for 595 imported); a five minute one, account security an hour back and
 * an hourly sweep of the three hours before the cursor read a steady poll's
 * records about twice, and the nine hours four times (2,397 for 593) - and
 * still import every activity Google makes readable late once: sign-ins
 * Google documents as readable in a couple of minutes even 90 minutes
 * late, account security "tens of minutes" late, OAuth tokens "a couple of
 * hours" late, and the one token "up to a few hours" late the connector's
 * own six-hourly sweep of the day before reads.
 */

const MINUTE_IN_MS: number = 60 * 1000;
const HOUR_IN_MS: number = 60 * MINUTE_IN_MS;
const POLL_INTERVAL_IN_MINUTES: number = 5;
const START: number = Date.parse("2026-11-02T00:00:00.000Z");
const LAST_POLL: number = START + 9 * HOUR_IN_MS;

const SETTINGS: SecurityConnectorSettings = {
  provider: SecurityEventConnectorProvider.GoogleWorkspace,
  config: { adminEmail: FAKE_ADMIN_EMAIL },
  secrets: { serviceAccountJson: FAKE_SERVICE_ACCOUNT_JSON },
  alertingOnly: false,
};

const TOKEN_PARAMETERS: Array<JSONObject> = [
  { name: "client_id", value: "1234.apps.googleusercontent.com" },
  { name: "app_name", value: "Calendar Sync" },
  { name: "scope", multiValue: ["https://www.googleapis.com/auth/calendar"] },
];

// An activity Google lists from readableAt on, at the time it happened.
interface Arrival {
  application: GoogleWorkspaceApplication;
  uniqueQualifier: string;
  readableAt: number;
  activity: JSONObject;
}

interface Poll {
  at: number;
  result: SecurityEventConnectionRunResult;
  // The poller's hourly sweep of the three hours before the cursor.
  sweptLate: boolean;
  // The connector's six-hourly sweep of the day before, for OAuth tokens.
  sweptTokens: boolean;
}

function arrival(data: {
  application: GoogleWorkspaceApplication;
  eventName: string;
  createdAt: number;
  lateInMinutes: number;
  uniqueQualifier: string;
  parameters?: Array<JSONObject> | undefined;
}): Arrival {
  return {
    application: data.application,
    uniqueQualifier: data.uniqueQualifier,
    readableAt: data.createdAt + data.lateInMinutes * MINUTE_IN_MS,
    activity: googleWorkspaceActivity(
      data.application,
      data.eventName,
      data.parameters || [],
      {
        id: {
          time: new Date(data.createdAt).toISOString(),
          uniqueQualifier: data.uniqueQualifier,
          applicationName: data.application,
          customerId: "C03az79cb",
        },
      },
    ),
  };
}

/*
 * A tenant's nine hours, half a minute past each minute so no activity
 * sits on a poll's edge: a sign-in a minute, readable a minute later; an
 * admin change every quarter hour, two minutes later; a password change
 * every three hours, 40 minutes later; an OAuth grant every half hour, 100
 * minutes later. And two outliers: a sign-in Google is 90 minutes late
 * with, and a grant it is five hours late with.
 */
function workload(): Array<Arrival> {
  const arrivals: Array<Arrival> = [];

  for (let minute: number = 0; minute < 9 * 60; minute++) {
    arrivals.push(
      arrival({
        application: GoogleWorkspaceApplication.Login,
        eventName: "login_success",
        createdAt: START + minute * MINUTE_IN_MS + 30 * 1000,
        lateInMinutes: 1,
        uniqueQualifier: `sign-in-${minute}`,
      }),
    );
  }

  for (let quarter: number = 0; quarter < 9 * 4; quarter++) {
    arrivals.push(
      arrival({
        application: GoogleWorkspaceApplication.Admin,
        eventName: "CHANGE_APPLICATION_SETTING",
        createdAt: START + (7.5 + 15 * quarter) * MINUTE_IN_MS,
        lateInMinutes: 2,
        uniqueQualifier: `admin-${quarter}`,
      }),
    );
  }

  for (const hour of [0, 3, 6]) {
    arrivals.push(
      arrival({
        application: GoogleWorkspaceApplication.UserAccounts,
        eventName: "password_change",
        createdAt: START + hour * HOUR_IN_MS + 20.5 * MINUTE_IN_MS,
        lateInMinutes: 40,
        uniqueQualifier: `password-${hour}`,
      }),
    );
  }

  for (let half: number = 0; half < 9 * 2; half++) {
    arrivals.push(
      arrival({
        application: GoogleWorkspaceApplication.Token,
        eventName: "authorize",
        createdAt: START + (10.5 + 30 * half) * MINUTE_IN_MS,
        lateInMinutes: 100,
        uniqueQualifier: `token-${half}`,
        parameters: TOKEN_PARAMETERS,
      }),
    );
  }

  arrivals.push(
    arrival({
      application: GoogleWorkspaceApplication.Login,
      eventName: "login_failure",
      createdAt: START + 140.5 * MINUTE_IN_MS,
      lateInMinutes: 90,
      uniqueQualifier: "late-sign-in",
    }),
    arrival({
      application: GoogleWorkspaceApplication.Token,
      eventName: "authorize",
      createdAt: START + 25.5 * MINUTE_IN_MS,
      lateInMinutes: 5 * 60,
      uniqueQualifier: "very-late-token",
      parameters: TOKEN_PARAMETERS,
    }),
  );

  return arrivals;
}

// What Google lists at a time: what it has made readable by then.
function readableAt(
  arrivals: Array<Arrival>,
  at: number,
): Dictionary<Array<JSONObject>> {
  const activities: Dictionary<Array<JSONObject>> = {};

  for (const candidate of arrivals) {
    if (candidate.readableAt <= at) {
      const listed: Array<JSONObject> = activities[candidate.application] || [];

      listed.push(candidate.activity);
      activities[candidate.application] = listed;
    }
  }

  return activities;
}

// google-workspace:<application>:<uniqueQualifier>:<time>:<index>
function uniqueQualifierOf(eventUid: string): string {
  return eventUid.split(":")[2] || "";
}

let clock: number;
// Every stored record's uniqueQualifier, with the polls that stored it.
let storedAt: Map<string, Array<number>>;
let storedUids: Set<string>;
let written: Array<JSONObject>;

beforeEach(() => {
  clock = START;
  storedAt = new Map();
  storedUids = new Set();
  written = [];

  getJestSpyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
    return new Date(clock);
  });
  getJestSpyOn(Semaphore, "lock").mockResolvedValue({});
  getJestSpyOn(Semaphore, "release").mockResolvedValue(undefined);
  getJestSpyOn(SecurityEventDedupe, "findExistingEventUids").mockImplementation(
    ((query: { ids: Array<string> }): Promise<Set<string>> => {
      return Promise.resolve(
        new Set(
          query.ids.filter((id: string): boolean => {
            return storedUids.has(id);
          }),
        ),
      );
    }) as never,
  );
  getJestSpyOn(SecurityEventService, "insertJsonRows").mockImplementation(((
    rows: Array<JSONObject>,
  ): Promise<void> => {
    for (const row of rows) {
      const eventUid: string = row["eventUid"] as string;
      const polls: Array<number> =
        storedAt.get(uniqueQualifierOf(eventUid)) || [];

      polls.push(clock);
      storedAt.set(uniqueQualifierOf(eventUid), polls);
      storedUids.add(eventUid);
    }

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
  ).mockResolvedValue(0 as never);
  getJestSpyOn(
    SecurityEventConnectionService,
    "updateOneById",
  ).mockImplementation(((update: { data: JSONObject }): Promise<void> => {
    written.push(update.data);
    return Promise.resolve();
  }) as never);

  for (const level of ["warn", "info", "error"]) {
    getJestSpyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

// Polls every five minutes until LAST_POLL, as the scheduler does.
async function pollTheDay(arrivals: Array<Arrival>): Promise<Array<Poll>> {
  const workspace: FakeWorkspace = {};
  const api: FakeWorkspaceApi = createFakeWorkspaceApi(workspace);
  const connector: GoogleWorkspaceConnector = new GoogleWorkspaceConnector(
    api.transport,
  );
  const polls: Array<Poll> = [];
  let cursor: string | undefined = undefined;
  let lastPollResult: JSONObject | undefined = undefined;

  for (
    clock = START + POLL_INTERVAL_IN_MINUTES * MINUTE_IN_MS;
    clock <= LAST_POLL;
    clock += POLL_INTERVAL_IN_MINUTES * MINUTE_IN_MS
  ) {
    workspace.activities = readableAt(arrivals, clock);

    const connection: SecurityEventConnection = new SecurityEventConnection();
    connection._id = "22222222-2222-4222-8222-222222222222";
    connection.projectId = new ObjectID("11111111-1111-4111-8111-111111111111");
    connection.name = "Workspace";
    connection.provider = SecurityEventConnectorProvider.GoogleWorkspace;
    connection.pollIntervalInMinutes = POLL_INTERVAL_IN_MINUTES;
    connection.isEnabled = true;

    if (cursor !== undefined) {
      connection.cursor = cursor;
    }

    if (lastPollResult !== undefined) {
      connection.lastPollResult = lastPollResult;
    }

    const result: SecurityEventConnectionRunResult =
      await SecurityEventConnectionPoller.executeConnection(
        connection,
        { type: "poll" },
        { connector, settings: SETTINGS },
      );
    const update: JSONObject = written[written.length - 1]!;

    if (typeof update["cursor"] === "string") {
      cursor = update["cursor"];
    }

    lastPollResult = update["lastPollResult"] as JSONObject;
    polls.push({
      at: clock,
      result,
      sweptLate: result.lateSweep !== undefined,
      sweptTokens: result.providerDetails?.["lateSweep"] !== undefined,
    });
  }

  return polls;
}

function sum(
  polls: Array<Poll>,
  count: (result: SecurityEventConnectionRunResult) => number,
): number {
  return polls.reduce((total: number, poll: Poll): number => {
    return total + count(poll.result);
  }, 0);
}

describe("Google Workspace polled every five minutes for nine hours (#12365)", () => {
  test("every poll reads to now and moves its cursor there; one an hour also sweeps, and the one after six o'clock sweeps tokens too", async () => {
    const polls: Array<Poll> = await pollTheDay(workload());

    expect(polls).toHaveLength(108);

    for (const poll of polls) {
      expect({
        at: new Date(poll.at).toISOString(),
        status: poll.result.status,
        complete: poll.result.complete,
        windowEnd: poll.result.windowEnd,
      }).toEqual({
        at: new Date(poll.at).toISOString(),
        status: "success",
        complete: true,
        windowEnd: new Date(poll.at).toISOString(),
      });
    }

    expect(
      polls
        .filter((poll: Poll): boolean => {
          return poll.sweptLate;
        })
        .map((poll: Poll): string => {
          return new Date(poll.at).toISOString().slice(11, 16);
        }),
    ).toEqual([
      "01:05",
      "02:05",
      "03:05",
      "04:05",
      "05:05",
      "06:05",
      "07:05",
      "08:05",
    ]);

    for (const poll of polls) {
      if (poll.sweptLate) {
        expect(poll.result.lateSweep).toMatchObject({ complete: true });
      }
    }

    expect(
      polls
        .filter((poll: Poll): boolean => {
          return poll.sweptTokens;
        })
        .map((poll: Poll): string => {
          return new Date(poll.at).toISOString().slice(11, 16);
        }),
    ).toEqual(["06:05"]);
  });

  test("a steady poll reads its records about twice, and the nine hours, sweeps included, under five times - where the two hour overlap read 22 times", async () => {
    const polls: Array<Poll> = await pollTheDay(workload());
    // After the first poll's day-long look back, the polls that do not sweep.
    const steady: Array<Poll> = polls.slice(1).filter((poll: Poll): boolean => {
      return !poll.sweptLate && !poll.sweptTokens;
    });
    const steadyRead: number = sum(
      steady,
      (result: SecurityEventConnectionRunResult): number => {
        return result.fetchedCount;
      },
    );
    const steadyImported: number = sum(
      steady,
      (result: SecurityEventConnectionRunResult): number => {
        return result.ingestedCount;
      },
    );
    const allRead: number = sum(
      polls,
      (result: SecurityEventConnectionRunResult): number => {
        return result.fetchedCount;
      },
    );
    const allImported: number = sum(
      polls,
      (result: SecurityEventConnectionRunResult): number => {
        return result.ingestedCount;
      },
    );

    expect(steady.length).toBeGreaterThan(90);
    expect(steadyImported).toBeGreaterThan(0);
    expect(steadyRead / steadyImported).toBeLessThanOrEqual(2);
    expect(allRead / allImported).toBeLessThan(5);
  });

  test("every activity Google made readable is imported once, the late ones within the hour, the very late token by the day's sweep", async () => {
    const arrivals: Array<Arrival> = workload();

    await pollTheDay(arrivals);

    // Nothing is stored twice.
    for (const [uniqueQualifier, polls] of storedAt) {
      expect({ uniqueQualifier, stored: polls.length }).toEqual({
        uniqueQualifier,
        stored: 1,
      });
    }

    // Everything readable an hour and five minutes before the last poll is stored.
    for (const candidate of arrivals) {
      if (candidate.readableAt <= LAST_POLL - 65 * MINUTE_IN_MS) {
        expect({
          uniqueQualifier: candidate.uniqueQualifier,
          stored: storedAt.has(candidate.uniqueQualifier),
        }).toEqual({
          uniqueQualifier: candidate.uniqueQualifier,
          stored: true,
        });
      }
    }

    const storedBy: (uniqueQualifier: string) => string = (
      uniqueQualifier: string,
    ): string => {
      return new Date(storedAt.get(uniqueQualifier)![0]!)
        .toISOString()
        .slice(11, 16);
    };

    // A sign-in 90 minutes late, readable at 03:50: the 04:05 sweep.
    expect(storedBy("late-sign-in")).toBe("04:05");
    // A password change 40 minutes late, readable at 01:00: the next poll.
    expect(storedBy("password-0")).toBe("01:05");
    // An OAuth grant 100 minutes late, readable at 01:50: the 02:05 sweep.
    expect(storedBy("token-0")).toBe("02:05");
    // An OAuth grant five hours late, readable at 05:25: the day's token sweep.
    expect(storedBy("very-late-token")).toBe("06:05");

    // A sign-in readable a minute after it happened: the poll after.
    expect(storedBy("sign-in-0")).toBe("00:05");
    expect(storedBy("sign-in-100")).toBe("01:45");
  });
});
