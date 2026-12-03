import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import type { SpyInstance } from "jest-mock";
import SecurityLogSource from "../../../../../Models/DatabaseModels/SecurityLogSource";
import LogService, {
  FindSecurityLogCandidatesData,
} from "../../../../../Server/Services/LogService";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "../../../../../Server/Services/OpenTelemetryIngestService";
import SecurityEventService from "../../../../../Server/Services/SecurityEventService";
import SecurityLogSourceService from "../../../../../Server/Services/SecurityLogSourceService";
import SecurityLogScanner, {
  LOG_SCAN_MAX_BACKLOG_IN_HOURS,
  LOG_SCAN_MAX_LINES_PER_RUN,
  LOG_SCAN_PAGE_SIZE,
  LOG_SCAN_SETTLE_IN_SECONDS,
  LOG_SCAN_WINDOW_IN_SECONDS,
  SECURITY_LOG_SCAN_PROJECT_WORK,
  SECURITY_LOGS_SERVICE_NAME,
  SecurityLogScanResult,
} from "../../../../../Server/Utils/SecurityEvent/LogScan/SecurityLogScanner";
import SecurityProjectWork, {
  SecurityProjectWorkLease,
} from "../../../../../Server/Utils/SecurityEvent/SecurityProjectWork";
import SecurityDataArrivals, {
  SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS,
} from "../../../../../Server/Utils/SecurityEvent/SecurityDataArrivals";
import { buildLogScanProjectsStatement } from "../../../../../Server/Utils/SecurityEvent/SecurityProjectReads";
import AnalyticsTableName from "../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import {
  AnsweredProjectReads,
  answerArrivals,
  answerProjectReads,
  stampsOf,
} from "../../../TestingUtils/SecurityProjectReads";
import SortOrder from "../../../../../Types/BaseDatabase/SortOrder";
import ThreatIntelEnricher from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import SecurityRequestTrace from "../../../../../Server/Utils/SecurityEvent/RequestTrace/SecurityRequestTrace";
import SpanService from "../../../../../Server/Services/SpanService";
import ExceptionInstanceService from "../../../../../Server/Services/ExceptionInstanceService";
import SecurityEventRequestOutcome from "../../../../../Types/SecurityEvent/SecurityEventRequestOutcome";
import OneUptimeDate from "../../../../../Types/Date";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import {
  SECURITY_LOG_RESOURCE_ID_ATTRIBUTE,
  SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE,
} from "../../../../../Types/SecurityCase/SecurityConnection";
import NormalizedSecurityEvent from "../../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import SecurityLogFormat, {
  SECURITY_LOG_ID_ATTRIBUTE,
} from "../../../../../Types/SecurityEvent/SecurityLogFormat";
import ServiceType from "../../../../../Types/Telemetry/ServiceType";
import {
  SSH_LINES,
  SUDO_LINES,
  WEB_LINES,
} from "../../../../Utils/SecurityEvent/LogParsers/LogParserFixtures";
import {
  FORTIGATE_LINES,
  PAN_LINES,
} from "../../../../Utils/SecurityEvent/LogParsers/FirewallFixtures";
import SecurityCaseIngest, {
  SecurityDetectionSignal,
} from "../../../../../Server/Utils/SecurityCase/SecurityCaseIngest";
import { LOG_THREATS_PER_SCAN_LIMIT } from "../../../../../Server/Utils/SecurityCase/SecurityLogCases";
import SecurityEntityRiskRecorder from "../../../../../Server/Utils/SecurityEvent/EntityRisk/SecurityEntityRiskRecorder";
import { SecurityRiskFinding } from "../../../../../Server/Utils/SecurityEvent/EntityRisk/SecurityEntityRiskFindings";
import SecurityDetectionSource from "../../../../../Types/SecurityCase/SecurityDetectionSource";
import SecurityEventDedupe from "../../../../../Server/Utils/SecurityEvent/SecurityEventDedupe";
import Semaphore from "../../../../../Server/Infrastructure/Semaphore";
import {
  entraExport,
  entraFailedSignIn,
} from "../../../../Utils/SecurityEvent/Connectors/EntraIdFixtures";
import Redis from "../../../../../Server/Infrastructure/Redis";
import logger from "../../../../../Server/Utils/Logger";
import RefusedTelemetryReader from "../../../../../Server/Utils/SecurityEvent/RefusedTelemetryReader";
import TelemetryIngestionBudgetStatusReader from "../../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetStatusReader";
import ProductType from "../../../../../Types/MeteredPlan/ProductType";
import {
  TelemetryIngestionBudgetScope,
  TelemetryIngestionBudgetSignalStatus,
  TelemetryIngestionBudgetState,
  TelemetryIngestionBudgetStatus,
} from "../../../../../Types/Telemetry/TelemetryIngestionBudget";
import {
  RefusedTelemetry,
  RefusedTelemetryKind,
  readRefusedTelemetryRecord,
} from "../../../../../Utils/SecurityEvent/RefusedTelemetry";

const NOW: Date = new Date("2026-10-19T12:00:00.000Z");
const UNTIL: Date = new Date(NOW.getTime() - LOG_SCAN_SETTLE_IN_SECONDS * 1000);
const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-00000000p101",
);
const SOURCE_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-00000000s101",
);
const LOGS_SERVICE_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-00000000e101",
);

interface StoredLog {
  id: string;
  arrivedAt: Date;
  body: string;
  attributes?: JSONObject | undefined;
  // The record the log was sent under.
  primaryEntityId?: string | undefined;
  primaryEntityType?: string | undefined;
  // The request it was written in.
  traceId?: string | undefined;
  spanId?: string | undefined;
  sessionId?: string | undefined;
}

function toClickhouse(date: Date): string {
  return date.toISOString().replace("T", " ").replace("Z", "");
}

// The second a line arrived in: what its createdAt, a DateTime, holds.
function arrivalSecond(log: StoredLog): number {
  return Math.floor(log.arrivedAt.getTime() / 1000);
}

// Where a read started: the window's start, or after a line, by its arrival second and id.
function readStart(read: FindSecurityLogCandidatesData): string {
  if (read.after) {
    return `after ${read.after.createdAt.toISOString()} ${read.after.keys.join(" ")}`;
  }

  return read.offset ? `${read.offset} lines in` : "the window's start";
}

function placeOf(log: StoredLog): string {
  return `after ${new Date(arrivalSecond(log) * 1000).toISOString()} ${log.id}`;
}

// The line each stored event came from, in the order they were stored.
function insertedLogIds(installed: Installed): Array<string> {
  return installed.inserted.map((row: JSONObject): string => {
    return String((row["attributes"] as JSONObject)[SECURITY_LOG_ID_ATTRIBUTE]);
  });
}

// The order the scan's read returns lines in: by arrival second, then id.
function compareLines(
  first: { second: number; id: string },
  second: { second: number; id: string },
): number {
  if (first.second !== second.second) {
    return first.second - second.second;
  }

  if (first.id === second.id) {
    return 0;
  }

  return first.id < second.id ? -1 : 1;
}

function logs(
  count: number,
  startAt: Date,
  everySeconds: number,
  body: string,
): Array<StoredLog> {
  const list: Array<StoredLog> = [];

  for (let index: number = 0; index < count; index++) {
    list.push({
      id: `0192f1a0-0000-7000-8000-${String(index).padStart(12, "0")}`,
      arrivedAt: new Date(
        startAt.getTime() + (index + 1) * everySeconds * 1000,
      ),
      body,
    });
  }

  return list;
}

interface Installed {
  reads: Array<FindSecurityLogCandidatesData>;
  // The id of every line a read returned, in the order returned.
  readIds: Array<string>;
  inserted: Array<JSONObject>;
  updates: Array<JSONObject>;
  enriched: Array<Array<NormalizedSecurityEvent>>;
  order: Array<string>;
}

// The Log table as the scan reads it: one project, by arrival, a page at a time.
function install(stored: Array<StoredLog>): Installed {
  const installed: Installed = {
    reads: [],
    readIds: [],
    inserted: [],
    updates: [],
    enriched: [],
    order: [],
  };

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

  jest
    .spyOn(LogService, "findSecurityLogCandidates")
    .mockImplementation(
      async (
        data: FindSecurityLogCandidatesData,
      ): Promise<Array<JSONObject>> => {
        installed.reads.push(data);

        const after: number = Math.floor(data.arrivedAfter.getTime() / 1000);
        const until: number = Math.floor(data.arrivedUntil.getTime() / 1000);
        const offset: number = data.offset || 0;

        // As ClickHouse reads them: by arrival second, then id, after the page before's last line.
        return stored
          .filter((log: StoredLog): boolean => {
            const arrived: number = arrivalSecond(log);

            return (
              data.projectId.toString() === PROJECT_ID.toString() &&
              arrived > after &&
              arrived <= until
            );
          })
          .sort((first: StoredLog, second: StoredLog): number => {
            return compareLines(
              { second: arrivalSecond(first), id: first.id },
              { second: arrivalSecond(second), id: second.id },
            );
          })
          .filter((log: StoredLog): boolean => {
            if (!data.after) {
              return true;
            }

            return (
              compareLines(
                { second: arrivalSecond(log), id: log.id },
                {
                  second: Math.floor(data.after.createdAt.getTime() / 1000),
                  id: data.after.keys[0]!,
                },
              ) > 0
            );
          })
          .slice(offset, offset + data.limit)
          .map((log: StoredLog): JSONObject => {
            installed.readIds.push(log.id);

            return {
              _id: log.id,
              time: toClickhouse(log.arrivedAt),
              // A DateTime: whole seconds, as ClickHouse answers it.
              createdAt: toClickhouse(
                new Date(arrivalSecond(log) * 1000),
              ).slice(0, 19),
              attributes: log.attributes || { "host.name": "web-03" },
              body: log.body,
              primaryEntityId: log.primaryEntityId,
              primaryEntityType: log.primaryEntityType,
              // The Log table's own columns: '' when the line was in no request.
              traceId: log.traceId || "",
              spanId: log.spanId || "",
              sessionId: log.sessionId || "",
            };
          });
      },
    );

  jest.spyOn(OTelIngestService, "telemetryServiceFromName").mockResolvedValue({
    serviceName: SECURITY_LOGS_SERVICE_NAME,
    primaryEntityId: LOGS_SERVICE_ID,
    primaryEntityType: ServiceType.OpenTelemetry,
    dataRententionInDays: 15,
    serviceRetentionConfig: null,
    serviceRetentionInDays: 15,
    projectRetentionConfig: null,
    projectRetentionInDays: 30,
  } as unknown as TelemetryServiceMetadata);

  jest
    .spyOn(ThreatIntelEnricher, "enrichNormalizedEvents")
    .mockImplementation(
      async (data: {
        events: Array<NormalizedSecurityEvent>;
      }): Promise<{ eventsMatched: number; valuesLookedUp: number }> => {
        installed.order.push("enrich");
        installed.enriched.push(data.events);
        return { eventsMatched: 0, valuesLookedUp: 0 };
      },
    );

  jest
    .spyOn(SecurityEventService, "insertJsonRows")
    .mockImplementation(async (rows: Array<JSONObject>): Promise<void> => {
      installed.order.push("insert");
      installed.inserted.push(...rows);
    });

  jest
    .spyOn(SecurityLogSourceService, "updateOneById")
    .mockImplementation(async (data: { data: unknown }): Promise<number> => {
      installed.updates.push(data.data as JSONObject);
      return 1;
    });

  return installed;
}

function source(
  cursor?: string | undefined,
  lastScanResult?: JSONObject | undefined,
): SecurityLogSource {
  const model: SecurityLogSource = new SecurityLogSource();
  model.id = SOURCE_ID;
  model.projectId = PROJECT_ID;
  model.isEnabled = true;

  if (cursor !== undefined) {
    model.cursor = cursor;
  }

  if (lastScanResult !== undefined) {
    model.lastScanResult = lastScanResult;
  }

  return model;
}

// A lease whose time runs out after `pages` checks: one per page read.
function leaseFor(pages: number): SecurityProjectWorkLease {
  let checks: number = 0;

  return {
    hasTimeLeft: (): boolean => {
      checks++;
      return checks <= pages;
    },
    keep: async (): Promise<boolean> => {
      return true;
    },
  };
}

describe("SecurityLogScanner.scanSource", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("stores each security record in the logs that arrived since the cursor, then moves the cursor", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const installed: Installed = install([
      ...logs(3, startAt, 20, SSH_LINES.failedPasswordInvalidUser),
      ...logs(1, startAt, 30, SUDO_LINES.commandRun),
      ...logs(1, startAt, 40, WEB_LINES.sqlInjectionEncoded),
      // A candidate line that holds no record.
      ...logs(1, startAt, 50, "Failed to start nginx.service"),
    ]);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
    );

    expect(result.logsRead).toBe(6);
    expect(result.eventsFound).toBe(5);
    expect(result.byFormat).toEqual({
      [SecurityLogFormat.SshSignIn]: 3,
      [SecurityLogFormat.Sudo]: 1,
      [SecurityLogFormat.WebAttack]: 1,
    });
    expect(result.windows).toBe(1);
    // It reached the present: nothing left part way, nothing skipped.
    expect(result.partialWindowStart).toBe("");
    expect(result.partialWindowProcessed).toBe(0);
    expect(result.skippedBacklog).toBe(false);

    // Attributed to the project's "OneUptime Logs" service.
    expect(installed.inserted).toHaveLength(5);

    for (const row of installed.inserted) {
      expect(row["projectId"]).toBe(PROJECT_ID.toString());
      expect(row["primaryEntityId"]).toBe(LOGS_SERVICE_ID.toString());
    }

    expect(installed.inserted[0]!["className"]).toBe("Authentication");
    expect(installed.inserted[0]!["principalIp"]).toBe("203.0.113.7");

    // Threat intel stamps its matches first, as ingest does.
    expect(installed.order).toEqual(["enrich", "insert"]);

    expect(installed.updates).toHaveLength(1);
    expect(installed.updates[0]!["cursor"]).toBe(UNTIL.toISOString());
    expect(installed.updates[0]!["lastScannedAt"]).toEqual(NOW);
    expect(installed.updates[0]!["lastEventFoundAt"]).toEqual(NOW);
    expect(installed.updates[0]!["lastError"]).toBeNull();
    expect(
      (installed.updates[0]!["lastScanResult"] as JSONObject)["eventsFound"],
    ).toBe(5);
  });

  test("a quiet window stores nothing, and still moves on", async () => {
    const installed: Installed = install([]);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -2).toISOString()),
    );

    expect(result.eventsFound).toBe(0);
    expect(installed.inserted).toHaveLength(0);
    expect(installed.enriched).toHaveLength(0);
    expect(installed.updates[0]!["cursor"]).toBe(UNTIL.toISOString());
    expect(installed.updates[0]!["lastEventFoundAt"]).toBeUndefined();
  });

  test("reads only its own project's logs", async () => {
    const installed: Installed = install([]);

    await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -20).toISOString()),
    );

    expect(installed.reads.length).toBeGreaterThan(0);

    for (const read of installed.reads) {
      expect(read.projectId.toString()).toBe(PROJECT_ID.toString());
    }
  });

  test("catches up window by window, and reads late logs from an hour back", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -30);
    const installed: Installed = install(
      logs(30, startAt, 59, SSH_LINES.failedPasswordRoot),
    );

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
    );

    expect(result.windows).toBe(6);
    expect(result.eventsFound).toBe(30);
    expect(installed.inserted).toHaveLength(30);

    const firstRead: FindSecurityLogCandidatesData = installed.reads[0]!;

    expect(firstRead.arrivedAfter.toISOString()).toBe(startAt.toISOString());
    expect(firstRead.happenedAfter.toISOString()).toBe(
      OneUptimeDate.addRemoveMinutes(startAt, -60).toISOString(),
    );
  });

  test("a scan hours behind catches up on every window, skipping none", async () => {
    const fiveHoursBack: Date = OneUptimeDate.addRemoveHours(NOW, -5);
    // One an hour, the last an hour ago.
    const installed: Installed = install(
      logs(4, fiveHoursBack, 60 * 60, SSH_LINES.failedPasswordRoot),
    );

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(fiveHoursBack.toISOString()),
    );

    // Pre-fix a scan more than an hour behind skipped ahead and lost these.
    expect(result.skippedBacklog).toBe(false);
    expect(result.eventsFound).toBe(4);
    expect(result.windows).toBe(
      Math.ceil(
        (UNTIL.getTime() - fiveHoursBack.getTime()) /
          (LOG_SCAN_WINDOW_IN_SECONDS * 1000),
      ),
    );
    expect(installed.reads[0]!.arrivedAfter.toISOString()).toBe(
      fiveHoursBack.toISOString(),
    );
    expect(installed.updates[0]!["cursor"]).toBe(UNTIL.toISOString());
  });

  test("a scan more than a day behind starts again a day back, and names the logs it skipped", async () => {
    const cursor: Date = OneUptimeDate.addRemoveHours(NOW, -30);
    const oldestRead: Date = OneUptimeDate.addRemoveHours(
      NOW,
      -LOG_SCAN_MAX_BACKLOG_IN_HOURS,
    );
    const installed: Installed = install([]);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(cursor.toISOString()),
    );

    expect(LOG_SCAN_MAX_BACKLOG_IN_HOURS).toBe(24);
    expect(result.skippedBacklog).toBe(true);
    expect(result.skippedFrom).toBe(cursor.toISOString());
    expect(result.skippedTo).toBe(oldestRead.toISOString());
    expect(installed.reads[0]!.arrivedAfter.toISOString()).toBe(
      oldestRead.toISOString(),
    );

    // The source's row keeps what was skipped, for the dashboard to show.
    const stored: JSONObject = installed.updates[0]![
      "lastScanResult"
    ] as JSONObject;
    expect(stored["skippedFrom"]).toBe(cursor.toISOString());
    expect(stored["skippedTo"]).toBe(oldestRead.toISOString());
  });

  test("a source with no cursor starts from now", async () => {
    const installed: Installed = install(
      logs(
        2,
        OneUptimeDate.addRemoveMinutes(NOW, -5),
        60,
        SSH_LINES.invalidUser,
      ),
    );

    await SecurityLogScanner.scanSource(source());

    expect(installed.reads).toHaveLength(0);
    expect(installed.updates[0]!["cursor"]).toBe(UNTIL.toISOString());
  });

  test("a busy window is read to its end, a page at a time, each page from the line after the last one read", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    // A hundred lines a second from half past one: pages end part way through a second.
    const stored: Array<StoredLog> = logs(
      LOG_SCAN_PAGE_SIZE * 2 + 500,
      new Date(startAt.getTime() + 1500),
      0.01,
      SSH_LINES.failedPasswordRoot,
    );
    const installed: Installed = install(stored);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
    );

    // Pre-fix a window stopped at 5,000 lines and the rest were never read.
    expect(result.logsRead).toBe(LOG_SCAN_PAGE_SIZE * 2 + 500);
    expect(result.eventsFound).toBe(LOG_SCAN_PAGE_SIZE * 2 + 500);
    expect(installed.inserted).toHaveLength(LOG_SCAN_PAGE_SIZE * 2 + 500);

    /*
     * #12358: each page starts after the last line of the page before -
     * its arrival second and id - never at an offset into the window,
     * which read the window up to it again.
     */
    expect(installed.reads.map(readStart)).toEqual([
      "the window's start",
      placeOf(stored[LOG_SCAN_PAGE_SIZE - 1]!),
      placeOf(stored[LOG_SCAN_PAGE_SIZE * 2 - 1]!),
    ]);
    expect(
      Math.floor(stored[LOG_SCAN_PAGE_SIZE - 1]!.arrivedAt.getTime() / 1000),
    ).toBe(Math.floor(stored[LOG_SCAN_PAGE_SIZE]!.arrivedAt.getTime() / 1000));

    // Every line read once, in the read's order: none skipped at a page's end, none twice.
    expect(insertedLogIds(installed)).toEqual(
      stored.map((log: StoredLog): string => {
        return log.id;
      }),
    );
    expect(result.partialWindowStart).toBe("");
    expect(installed.updates[0]!["cursor"]).toBe(UNTIL.toISOString());
  });

  test("a scan that reaches its line budget stops part way through a window, and the next goes on from the line after", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const total: number = LOG_SCAN_MAX_LINES_PER_RUN + 1500;
    const stored: Array<StoredLog> = logs(
      total,
      OneUptimeDate.addRemoveSeconds(startAt, 1),
      0.001,
      "invalid user but no address",
    );
    const installed: Installed = install(stored);
    const last: StoredLog = stored[LOG_SCAN_MAX_LINES_PER_RUN - 1]!;

    const first: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
    );

    expect(first.logsRead).toBe(LOG_SCAN_MAX_LINES_PER_RUN);
    expect(first.windows).toBe(0);
    expect(first.partialWindowStart).toBe(startAt.toISOString());
    expect(first.partialWindowProcessed).toBe(LOG_SCAN_MAX_LINES_PER_RUN);
    // The last line it read, by when it arrived and its id: where the next goes on from (#12358).
    expect(first.partialWindowLastArrivedAt).toBe(
      new Date(arrivalSecond(last) * 1000).toISOString(),
    );
    expect(first.partialWindowLastKeys).toEqual([last.id]);
    // The cursor stays at the window it stopped in.
    expect(installed.updates[0]!["cursor"]).toBe(startAt.toISOString());

    installed.reads.length = 0;

    const second: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(
        installed.updates[0]!["cursor"] as string,
        installed.updates[0]!["lastScanResult"] as JSONObject,
      ),
    );

    expect(readStart(installed.reads[0]!)).toBe(placeOf(last));
    expect(second.logsRead).toBe(1500);
    // Every line read once across the two scans: none skipped, none twice.
    expect(installed.readIds).toEqual(
      stored.map((log: StoredLog): string => {
        return log.id;
      }),
    );
    expect(second.partialWindowStart).toBe("");
    expect(second.partialWindowLastArrivedAt).toBe("");
    expect(second.partialWindowLastKeys).toEqual([]);
    expect(installed.updates[1]!["cursor"]).toBe(UNTIL.toISOString());
  });

  test("a scan that runs out of time stops at a page, and the next goes on from there", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const stored: Array<StoredLog> = logs(
      LOG_SCAN_PAGE_SIZE * 3,
      OneUptimeDate.addRemoveSeconds(startAt, 1),
      0.01,
      SSH_LINES.failedPasswordRoot,
    );
    const installed: Installed = install(stored);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
      leaseFor(2),
    );

    // The events of the pages it read are stored; the rest wait.
    expect(result.logsRead).toBe(LOG_SCAN_PAGE_SIZE * 2);
    expect(installed.inserted).toHaveLength(LOG_SCAN_PAGE_SIZE * 2);
    expect(result.partialWindowStart).toBe(startAt.toISOString());
    expect(result.partialWindowProcessed).toBe(LOG_SCAN_PAGE_SIZE * 2);
    expect(result.partialWindowLastKeys).toEqual([
      stored[LOG_SCAN_PAGE_SIZE * 2 - 1]!.id,
    ]);
    expect(installed.updates[0]!["cursor"]).toBe(startAt.toISOString());
  });

  test("a scan that loses its project's lease stops after the page in hand", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const stored: Array<StoredLog> = logs(
      LOG_SCAN_PAGE_SIZE * 3,
      OneUptimeDate.addRemoveSeconds(startAt, 1),
      0.01,
      "invalid user but no address",
    );
    const installed: Installed = install(stored);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
      {
        hasTimeLeft: (): boolean => {
          return true;
        },
        keep: async (): Promise<boolean> => {
          return false;
        },
      },
    );

    expect(installed.reads).toHaveLength(1);
    expect(result.partialWindowStart).toBe(startAt.toISOString());
    expect(result.partialWindowProcessed).toBe(LOG_SCAN_PAGE_SIZE);
    expect(result.partialWindowLastKeys).toEqual([
      stored[LOG_SCAN_PAGE_SIZE - 1]!.id,
    ]);
  });

  test("a stopping point from another cursor is not resumed", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const installed: Installed = install([]);

    await SecurityLogScanner.scanSource(
      source(startAt.toISOString(), {
        partialWindowStart: OneUptimeDate.addRemoveMinutes(
          startAt,
          -5,
        ).toISOString(),
        partialWindowProcessed: 4000,
        partialWindowLastArrivedAt: startAt.toISOString(),
        partialWindowLastKeys: ["0192f1a0-0000-7000-8000-000000004000"],
      }),
    );

    expect(readStart(installed.reads[0]!)).toBe("the window's start");
  });

  test("a stopping point a scan from before #12358 kept as a count is gone on from once, by passing over the lines it counted", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const stored: Array<StoredLog> = logs(
      LOG_SCAN_PAGE_SIZE * 2 + 500,
      new Date(startAt.getTime() + 1500),
      0.01,
      SSH_LINES.failedPasswordRoot,
    );
    const installed: Installed = install(stored);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString(), {
        partialWindowStart: startAt.toISOString(),
        partialWindowProcessed: 1500,
      }),
    );

    // The window's first page passes over them; the next starts after its last line.
    expect(installed.reads.map(readStart)).toEqual([
      "1500 lines in",
      placeOf(stored[2499]!),
    ]);
    expect(installed.readIds).toEqual(
      stored.slice(1500).map((log: StoredLog): string => {
        return log.id;
      }),
    );
    expect(result.logsRead).toBe(1000);
    expect(result.partialWindowStart).toBe("");
  });

  test("a scan stopped twice in one window goes on from the line after each time, and counts every line of the window", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const stored: Array<StoredLog> = logs(
      LOG_SCAN_PAGE_SIZE * 3 + 10,
      new Date(startAt.getTime() + 1500),
      0.01,
      SSH_LINES.failedPasswordRoot,
    );
    const installed: Installed = install(stored);

    const first: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
      leaseFor(1),
    );
    const second: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString(), first as unknown as JSONObject),
      leaseFor(1),
    );
    const third: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString(), second as unknown as JSONObject),
    );

    expect(first.partialWindowProcessed).toBe(LOG_SCAN_PAGE_SIZE);
    expect(second.partialWindowProcessed).toBe(LOG_SCAN_PAGE_SIZE * 2);
    expect(second.partialWindowLastKeys).toEqual([
      stored[LOG_SCAN_PAGE_SIZE * 2 - 1]!.id,
    ]);
    expect(third.logsRead).toBe(LOG_SCAN_PAGE_SIZE + 10);
    expect(third.partialWindowStart).toBe("");
    expect(installed.readIds).toEqual(
      stored.map((log: StoredLog): string => {
        return log.id;
      }),
    );
  });

  test("an event keeps the time its log line was written and names the record it came from", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const stored: Array<StoredLog> = logs(
      1,
      startAt,
      30,
      SSH_LINES.failedPasswordRoot,
    );
    const installed: Installed = install(stored);

    await SecurityLogScanner.scanSource(source(startAt.toISOString()));

    const row: JSONObject = installed.inserted[0]!;

    expect(String(row["time"]).startsWith("2026-10-19 11:57:30")).toBe(true);
    expect(row["eventUid"]).toBe(`log:${stored[0]!.id}`);
    expect((row["attributes"] as JSONObject)["oneuptime.log.id"]).toBe(
      stored[0]!.id,
    );
  });

  test("an event names the record its log was sent under, so Security Events connects it to that host exactly", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const hostId: string = "0192f1a0-0000-7000-8000-0000000000aa";
    const stored: Array<StoredLog> = logs(
      2,
      startAt,
      30,
      SSH_LINES.failedPasswordRoot,
    );
    stored[0]!.primaryEntityId = hostId;
    stored[0]!.primaryEntityType = ServiceType.Host;
    const installed: Installed = install(stored);

    await SecurityLogScanner.scanSource(source(startAt.toISOString()));

    const first: JSONObject = installed.inserted[0]![
      "attributes"
    ] as JSONObject;
    const second: JSONObject = installed.inserted[1]![
      "attributes"
    ] as JSONObject;

    expect(first[SECURITY_LOG_RESOURCE_ID_ATTRIBUTE]).toBe(hostId);
    expect(first[SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE]).toBe(ServiceType.Host);
    // A log that names no record connects its event to none.
    expect(second[SECURITY_LOG_RESOURCE_ID_ATTRIBUTE]).toBeUndefined();
  });

  test("an event made from a line written inside a traced request carries its trace, span and session", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const stored: Array<StoredLog> = logs(
      2,
      startAt,
      30,
      WEB_LINES.sqlInjectionEncoded,
    );
    stored[0]!.traceId = "4bf92f3577b34da6a3ce929d0e0e4736";
    stored[0]!.spanId = "00f067aa0ba902b7";
    stored[0]!.sessionId = "session-1";
    const installed: Installed = install(stored);
    jest.spyOn(SpanService, "findSpansOfTraces").mockResolvedValue([]);
    jest
      .spyOn(ExceptionInstanceService, "findExceptionsOfTraces")
      .mockResolvedValue([]);

    await SecurityLogScanner.scanSource(source(startAt.toISOString()));

    expect(installed.inserted[0]!["traceId"]).toBe(
      "4bf92f3577b34da6a3ce929d0e0e4736",
    );
    expect(installed.inserted[0]!["spanId"]).toBe("00f067aa0ba902b7");
    expect(installed.inserted[0]!["sessionId"]).toBe("session-1");
    // A line in no request names none, and is not followed.
    expect(installed.inserted[1]!["traceId"]).toBe("");
    expect(installed.inserted[1]!["sessionId"]).toBe("");
  });

  test("each event is followed into its request before threat intel reads it, and stored knowing what happened next", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const stored: Array<StoredLog> = logs(
      1,
      startAt,
      30,
      JSON.stringify({
        name: "Error",
        message:
          "Page not found - /sitemap.xml?offset=1;SELECT%20IF((SLEEP(16)),1,2356)",
        stack: "Error: Page not found - /sitemap.xml?offset=1;SELECT...",
      }),
    );
    stored[0]!.traceId = "4bf92f3577b34da6a3ce929d0e0e4736";
    stored[0]!.spanId = "00f067aa0ba902b7";
    const installed: Installed = install(stored);
    const traceReads: Array<Array<string>> = [];

    jest
      .spyOn(SpanService, "findSpansOfTraces")
      .mockImplementation(
        async (data: {
          traceIds: Array<string>;
        }): Promise<Array<JSONObject>> => {
          installed.order.push("follow");
          traceReads.push(data.traceIds);

          return [
            {
              traceId: "4bf92f3577b34da6a3ce929d0e0e4736",
              spanId: "aaaaaaaaaaaaaaaa",
              parentSpanId: "",
              name: "GET",
              kind: "SPAN_KIND_SERVER",
              statusCode: 0,
              durationUnixNano: "3000000",
              attributes: {
                "http.response.status_code": "404",
                "http.request.method": "GET",
                "network.peer.address": "198.51.100.23",
                "client.address": "198.51.100.23",
                "user_agent.original": "Mozilla/5.0 (scanner)",
              },
            },
            {
              traceId: "4bf92f3577b34da6a3ce929d0e0e4736",
              spanId: "00f067aa0ba902b7",
              parentSpanId: "aaaaaaaaaaaaaaaa",
              name: "router",
              kind: "SPAN_KIND_INTERNAL",
              statusCode: 0,
              durationUnixNano: "1000000",
              attributes: {},
            },
          ];
        },
      );
    jest
      .spyOn(ExceptionInstanceService, "findExceptionsOfTraces")
      .mockResolvedValue([]);

    await SecurityLogScanner.scanSource(source(startAt.toISOString()));

    expect(traceReads).toEqual([["4bf92f3577b34da6a3ce929d0e0e4736"]]);
    expect(installed.order).toEqual(["follow", "enrich", "insert"]);

    const row: JSONObject = installed.inserted[0]!;
    const attributes: JSONObject = row["attributes"] as JSONObject;

    // The request as the trace tells it: turned away, from this client.
    expect(row["requestOutcome"]).toBe(SecurityEventRequestOutcome.Rejected);
    expect(row["severityName"]).toBe("Low");
    expect(row["principalIp"]).toBe("198.51.100.23");
    expect(row["targetResource"]).toBe(
      "/sitemap.xml?offset=1;SELECT%20IF((SLEEP(16)),1,2356)",
    );
    expect(row["message"]).toBe(
      "SQL injection attempt: GET /sitemap.xml?offset=1;SELECT%20IF((SLEEP(16)),1,2356) → 404",
    );
    expect(attributes["http.response.status_code"]).toBe("404");
    expect(attributes["oneuptime.request.span_id"]).toBe("aaaaaaaaaaaaaaaa");
    // Threat intel saw the address the trace found.
    expect(installed.enriched[0]![0]!.principalIp).toBe("198.51.100.23");
  });

  test("a trace that cannot be read leaves the events as their lines said them, and still stores them", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const stored: Array<StoredLog> = logs(
      1,
      startAt,
      30,
      WEB_LINES.pathTraversal,
    );
    stored[0]!.traceId = "4bf92f3577b34da6a3ce929d0e0e4736";
    const installed: Installed = install(stored);
    jest
      .spyOn(SpanService, "findSpansOfTraces")
      .mockRejectedValue(new Error("ClickHouse timed out"));
    jest
      .spyOn(ExceptionInstanceService, "findExceptionsOfTraces")
      .mockResolvedValue([]);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
    );

    expect(result.eventsFound).toBe(1);
    expect(installed.inserted).toHaveLength(1);
    // The access log's own status still says how far it got.
    expect(installed.inserted[0]!["requestOutcome"]).toBe(
      SecurityEventRequestOutcome.Rejected,
    );
  });

  test("events that name no trace are never followed", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    install(logs(3, startAt, 30, SSH_LINES.failedPasswordRoot));
    const follow: SpyInstance<typeof SpanService.findSpansOfTraces> =
      jest.spyOn(SpanService, "findSpansOfTraces");

    await SecurityLogScanner.scanSource(source(startAt.toISOString()));

    expect(follow).not.toHaveBeenCalled();
    expect(SecurityRequestTrace).toBeDefined();
  });

  test("a store that fails leaves the cursor where it was", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const installed: Installed = install(
      logs(1, startAt, 30, SSH_LINES.failedPasswordRoot),
    );
    jest
      .spyOn(SecurityEventService, "insertJsonRows")
      .mockRejectedValue(new Error("ClickHouse is down"));

    await expect(
      SecurityLogScanner.scanSource(source(startAt.toISOString())),
    ).rejects.toThrow("ClickHouse is down");
    expect(installed.updates).toHaveLength(0);
  });
});

/*
 * A SENSITIVE FILE A SITE SERVED (#10912), as the scan stores a page: a
 * 200 the page's other requests decide is stored as what it was - the
 * file, Critical, or the site's own page, a probe that found nothing - and
 * one nothing decides is not stored at all.
 */
describe("SecurityLogScanner.scanSource - a sensitive file a site served", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  function request(data: {
    index: number;
    target: string;
    status: number;
    size: number;
    site: string;
  }): StoredLog {
    return {
      id: `0192f1a0-0000-7000-8000-10912${String(data.index).padStart(7, "0")}`,
      arrivedAt: new Date(
        OneUptimeDate.addRemoveMinutes(NOW, -3).getTime() + data.index * 1000,
      ),
      body: `198.51.100.23 - - [19/Oct/2026:11:57:00 +0000] "GET ${data.target} HTTP/1.1" ${data.status} ${data.size} "-" "Mozilla/5.0 zgrab/0.x"`,
      primaryEntityId: data.site,
      primaryEntityType: ServiceType.OpenTelemetry,
    };
  }

  const LEAKING_SITE: string = "0192f1a0-0000-7000-8000-0000000a1001";
  const APP_SITE: string = "0192f1a0-0000-7000-8000-0000000a1002";
  const QUIET_SITE: string = "0192f1a0-0000-7000-8000-0000000a1003";

  test("stores the leaked .env as served, a single-page app's probes as its own page, and nothing for a 200 nothing decides", async () => {
    const installed: Installed = install([
      // A site that leaks its .env, and answers 404 for what it doesn't have.
      request({
        index: 1,
        target: "/.env",
        status: 200,
        size: 412,
        site: LEAKING_SITE,
      }),
      request({
        index: 2,
        target: "/.git/config",
        status: 404,
        size: 153,
        site: LEAKING_SITE,
      }),
      // A single-page app: its page, 1,789 bytes, for every path.
      request({
        index: 3,
        target: "/.env",
        status: 200,
        size: 1789,
        site: APP_SITE,
      }),
      request({
        index: 4,
        target: "/.git/config",
        status: 200,
        size: 1789,
        site: APP_SITE,
      }),
      // A site whose one 200 nothing else of the page decides.
      request({
        index: 5,
        target: "/.aws/credentials",
        status: 200,
        size: 1789,
        site: QUIET_SITE,
      }),
    ]);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -4).toISOString()),
    );

    expect(result.logsRead).toBe(5);
    // The lone 200 is no event.
    expect(result.eventsFound).toBe(4);
    expect(installed.inserted).toHaveLength(4);

    const stored: Array<string> = installed.inserted.map(
      (row: JSONObject): string => {
        return `${String(row["message"])} | ${String(row["severityName"])} | ${String(row["requestOutcome"])}`;
      },
    );

    expect(stored).toEqual([
      "Sensitive file served: GET /.env → 200 | Critical | Reached App",
      "Request for a sensitive file: GET /.git/config → 404 | Low | Rejected",
      "Request for a sensitive file: GET /.env → 200 | Low | Rejected",
      "Request for a sensitive file: GET /.git/config → 200 | Low | Rejected",
    ]);
  });

  test("a page of nothing but 200s nothing decides stores nothing, and still moves on", async () => {
    const installed: Installed = install([
      request({
        index: 1,
        target: "/.env",
        status: 200,
        size: 1789,
        site: QUIET_SITE,
      }),
    ]);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -4).toISOString()),
    );

    expect(result.logsRead).toBe(1);
    expect(result.eventsFound).toBe(0);
    expect(installed.inserted).toEqual([]);
    expect(installed.updates[0]!["cursor"]).toBe(UNTIL.toISOString());
  });
});

/*
 * A LONE REQUEST FOR /.env, JUDGED BY WHAT ITS SITE ANSWERED BEFORE (#11036):
 * the scan keeps what its pages said of each site, from one page to the next
 * and, through the cache, from one scan to the next - one read and at most
 * one write a scan.
 */
describe("SecurityLogScanner.scanSource - a lone request judged by what its site answered before", () => {
  const CLASSIC_SITE: string = "0192f1a0-0000-7000-8000-0000000b1001";
  const APP_SITE: string = "0192f1a0-0000-7000-8000-0000000b1002";

  // The cache, kept across the scans of a test, and what each scan asked it.
  let cached: Map<string, JSONObject>;
  let cacheReads: number;
  let cacheWrites: number;

  function installCache(): void {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockImplementation(
        async (namespace: string, key: string): Promise<JSONObject | null> => {
          cacheReads++;
          const value: JSONObject | undefined = cached.get(
            `${namespace}-${key}`,
          );
          return value
            ? (JSON.parse(JSON.stringify(value)) as JSONObject)
            : null;
        },
      );
    jest
      .spyOn(GlobalCache, "setJSON")
      .mockImplementation(
        async (
          namespace: string,
          key: string,
          value: JSONObject,
        ): Promise<void> => {
          cacheWrites++;
          cached.set(
            `${namespace}-${key}`,
            JSON.parse(JSON.stringify(value)) as JSONObject,
          );
        },
      );
  }

  beforeEach(() => {
    cached = new Map();
    cacheReads = 0;
    cacheWrites = 0;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  let index: number = 0;

  function request(data: {
    target: string;
    status: number;
    size: number;
    site: string;
    arrivedAt?: Date;
  }): StoredLog {
    index++;

    return {
      id: `0192f1a0-0000-7000-8000-11036${String(index).padStart(7, "0")}`,
      arrivedAt:
        data.arrivedAt ||
        new Date(
          OneUptimeDate.addRemoveMinutes(NOW, -3).getTime() +
            (index % 60) * 1000,
        ),
      body: `198.51.100.23 - - [19/Oct/2026:11:57:00 +0000] "GET ${data.target} HTTP/1.1" ${data.status} ${data.size} "-" "Mozilla/5.0 zgrab/0.x"`,
      primaryEntityId: data.site,
      primaryEntityType: ServiceType.OpenTelemetry,
    };
  }

  function storedLines(installed: Installed): Array<string> {
    return installed.inserted.map((row: JSONObject): string => {
      return `${String(row["message"])} | ${String(row["severityName"])} | ${String(row["requestOutcome"])}`;
    });
  }

  // One scan of what arrived in the last four minutes.
  async function scan(stored: Array<StoredLog>): Promise<{
    installed: Installed;
    result: SecurityLogScanResult;
    reads: number;
    writes: number;
  }> {
    const readsBefore: number = cacheReads;
    const writesBefore: number = cacheWrites;
    const installed: Installed = install(stored);
    installCache();

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -4).toISOString()),
    );

    jest.restoreAllMocks();

    return {
      installed,
      result,
      reads: cacheReads - readsBefore,
      writes: cacheWrites - writesBefore,
    };
  }

  test("a scan learns the site answers 404; the next stores the lone /.env it served as served, Critical, where it stored nothing before", async () => {
    const first: { installed: Installed; reads: number; writes: number } =
      await scan([
        request({
          target: "/.git/config",
          status: 404,
          size: 153,
          site: CLASSIC_SITE,
        }),
      ]);

    expect(storedLines(first.installed)).toEqual([
      "Request for a sensitive file: GET /.git/config → 404 | Low | Rejected",
    ]);
    // It read what was kept before it wrote, once each.
    expect(first.reads).toBe(1);
    expect(first.writes).toBe(1);

    const second: {
      installed: Installed;
      result: SecurityLogScanResult;
      reads: number;
      writes: number;
    } = await scan([
      request({ target: "/.env", status: 200, size: 412, site: CLASSIC_SITE }),
    ]);

    expect(second.result.eventsFound).toBe(1);
    expect(storedLines(second.installed)).toEqual([
      "Sensitive file served: GET /.env → 200 | Critical | Reached App",
    ]);
    expect(second.reads).toBe(1);
    expect(second.writes).toBe(1);
  });

  test("and not when what the site answered before says the size is its own page", async () => {
    await scan([
      request({ target: "/.env", status: 200, size: 1789, site: APP_SITE }),
      request({
        target: "/.git/config",
        status: 200,
        size: 1789,
        site: APP_SITE,
      }),
      request({
        target: "/.git/config",
        status: 404,
        size: 153,
        site: CLASSIC_SITE,
      }),
    ]);

    const second: { installed: Installed } = await scan([
      request({
        target: "/.aws/credentials",
        status: 200,
        size: 1789,
        site: APP_SITE,
      }),
    ]);

    expect(storedLines(second.installed)).toEqual([
      "Request for a sensitive file: GET /.aws/credentials → 200 | Low | Rejected",
    ]);
  });

  test("a lone /.env on the page after its site's 404s needs no cache at all: the scan's pages teach each other", async () => {
    const stored: Array<StoredLog> = [];
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);

    // A full page of the site's 404s, then the .env alone on the next.
    for (let line: number = 0; line < LOG_SCAN_PAGE_SIZE; line++) {
      stored.push(
        request({
          target: `/.env.${line}`,
          status: 404,
          size: 153,
          site: CLASSIC_SITE,
          arrivedAt: new Date(startAt.getTime() + 1000),
        }),
      );
    }

    stored.push(
      request({
        target: "/.env",
        status: 200,
        size: 412,
        site: CLASSIC_SITE,
        arrivedAt: new Date(startAt.getTime() + 2000),
      }),
    );

    const installed: Installed = install(stored);
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -4).toISOString()),
    );

    // Two pages, the second holding only the .env.
    expect(installed.reads.length).toBeGreaterThanOrEqual(2);
    expect(result.logsRead).toBe(LOG_SCAN_PAGE_SIZE + 1);
    expect(storedLines(installed).slice(-1)).toEqual([
      "Sensitive file served: GET /.env → 200 | Critical | Reached App",
    ]);
  });

  test("THE COST BOUND: three pages of lone requests from many sites read the cache once, and write it once", async () => {
    const stored: Array<StoredLog> = [];
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);

    for (let line: number = 0; line < LOG_SCAN_PAGE_SIZE * 2 + 10; line++) {
      stored.push(
        request({
          target: `/.env.${line}`,
          status: 200,
          size: 1789,
          site: `0192f1a0-0000-7000-8000-0000${String(line % 150).padStart(8, "0")}`,
          arrivedAt: new Date(startAt.getTime() + 1000),
        }),
      );
    }

    const run: { installed: Installed; reads: number; writes: number } =
      await scan(stored);

    expect(run.installed.reads.length).toBe(3);
    expect(run.reads).toBe(1);
    expect(run.writes).toBe(1);
  });

  test("a scan with no request for a sensitive file asks the cache nothing", async () => {
    const run: { reads: number; writes: number } = await scan([
      {
        id: "0192f1a0-0000-7000-8000-110360000999",
        arrivedAt: OneUptimeDate.addRemoveMinutes(NOW, -2),
        body: SSH_LINES.failedPasswordInvalidUser,
      },
    ]);

    expect(run.reads).toBe(0);
    expect(run.writes).toBe(0);
  });

  test("a cache that cannot be read fails nothing: the lone request is left out, as before", async () => {
    const installed: Installed = install([
      request({ target: "/.env", status: 200, size: 412, site: CLASSIC_SITE }),
    ]);
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockRejectedValue(new Error("ECONNREFUSED"));
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined as never;
    });

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -4).toISOString()),
    );

    expect(result.eventsFound).toBe(0);
    expect(installed.updates[0]!["lastError"]).toBeNull();
  });
});

describe("SecurityLogScanner.scanProject", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("scans each of the project's enabled sources, and records a failure on it", async () => {
    const installed: Installed = install([]);
    jest
      .spyOn(LogService, "findSecurityLogCandidates")
      .mockRejectedValue(new Error("Log table unreachable"));

    // A cursor a minute back, so there is a window to read.
    const findAll: SpyInstance<typeof SecurityLogSourceService.findAllBy> = jest
      .spyOn(SecurityLogSourceService, "findAllBy")
      .mockResolvedValue([
        source(OneUptimeDate.addRemoveMinutes(NOW, -1).toISOString()),
      ] as never);

    await SecurityLogScanner.scanProject(PROJECT_ID);

    expect(installed.updates[0]!["lastError"]).toBe("Log table unreachable");
    expect(findAll).toHaveBeenCalledWith({
      query: { projectId: PROJECT_ID, isEnabled: true },
      /*
       * The cursor, where the last scan stopped within its window, and which
       * threats open cases.
       */
      select: {
        _id: true,
        projectId: true,
        cursor: true,
        lastScanResult: true,
        caseMinimumSeverity: true,
      },
      sort: { _id: SortOrder.Ascending },
      props: { isRoot: true },
    });
  });

  test("a turn with no time left scans no further source", async () => {
    install([]);
    jest
      .spyOn(SecurityLogSourceService, "findAllBy")
      .mockResolvedValue([source(UNTIL.toISOString())] as never);
    const scan: SpyInstance<typeof SecurityLogScanner.scanSource> = jest.spyOn(
      SecurityLogScanner,
      "scanSource",
    );

    await SecurityLogScanner.scanProject(PROJECT_ID, leaseFor(0));

    expect(scan).not.toHaveBeenCalled();
  });
});

describe("SecurityLogScanner.enqueueProjectsWithEnabledSources", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
  const READ_THROUGH: Date = new Date("2026-12-03T09:59:30.000Z");
  const LAST_SCAN: Date = new Date("2026-12-03T09:59:45.000Z");
  const ARRIVED_PROJECT: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
  const QUIET_PROJECT: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
  const NEW_PROJECT: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

  function queued(
    enqueue: SpyInstance<typeof SecurityProjectWork.enqueueProjects>,
  ): Array<string> {
    return (enqueue.mock.calls[0]![1] as Array<ObjectID>).map(
      (projectId: ObjectID): string => {
        return projectId.toString();
      },
    );
  }

  test("puts in line, in one read, only the projects whose logs arrived after what their scans read - and scans none itself", async () => {
    const reads: AnsweredProjectReads = answerProjectReads(
      SecurityLogSourceService,
      [
        // Logs arrived after its scan's cursor: due.
        {
          projectId: ARRIVED_PROJECT,
          kind: null,
          readThrough: READ_THROUGH.toISOString(),
          lastTurnAt: LAST_SCAN,
        },
        // Nothing since its last scan read: left out (#12148).
        {
          projectId: QUIET_PROJECT,
          kind: null,
          readThrough: READ_THROUGH.toISOString(),
          lastTurnAt: LAST_SCAN,
        },
        // A source not scanned yet: due.
        {
          projectId: NEW_PROJECT,
          kind: null,
          readThrough: null,
          lastTurnAt: null,
        },
      ],
    );
    const arrivals: SpyInstance<typeof SecurityDataArrivals.read> =
      answerArrivals({
        [AnalyticsTableName.Log]: stampsOf({
          [ARRIVED_PROJECT]: READ_THROUGH.getTime() + 5000,
          [QUIET_PROJECT]: READ_THROUGH.getTime() - 10 * 60 * 1000,
        }),
      });
    const enqueue: SpyInstance<typeof SecurityProjectWork.enqueueProjects> =
      jest.spyOn(SecurityProjectWork, "enqueueProjects").mockResolvedValue(2);
    const scan: SpyInstance<typeof SecurityLogScanner.scanSource> = jest.spyOn(
      SecurityLogScanner,
      "scanSource",
    );

    await expect(
      SecurityLogScanner.enqueueProjectsWithEnabledSources(NOW),
    ).resolves.toBe(2);

    expect(reads.statements).toEqual([buildLogScanProjectsStatement()]);
    expect(arrivals).toHaveBeenCalledTimes(1);
    expect(arrivals).toHaveBeenCalledWith(AnalyticsTableName.Log, [
      ARRIVED_PROJECT,
      QUIET_PROJECT,
      NEW_PROJECT,
    ]);
    expect(enqueue.mock.calls[0]![0]).toBe(SECURITY_LOG_SCAN_PROJECT_WORK);
    expect(queued(enqueue)).toEqual([ARRIVED_PROJECT, NEW_PROJECT]);
    expect(enqueue.mock.calls[0]![2]).toBe(NOW);
    expect(scan).not.toHaveBeenCalled();
  });

  test("with the stamps unknown, every project with an enabled source is put in line, as before", async () => {
    answerProjectReads(SecurityLogSourceService, [
      {
        projectId: ARRIVED_PROJECT,
        readThrough: READ_THROUGH,
        lastTurnAt: LAST_SCAN,
      },
      {
        projectId: QUIET_PROJECT,
        readThrough: READ_THROUGH,
        lastTurnAt: LAST_SCAN,
      },
    ]);
    answerArrivals({});
    const enqueue: SpyInstance<typeof SecurityProjectWork.enqueueProjects> =
      jest.spyOn(SecurityProjectWork, "enqueueProjects").mockResolvedValue(2);

    await SecurityLogScanner.enqueueProjectsWithEnabledSources(NOW);

    expect(queued(enqueue)).toEqual([ARRIVED_PROJECT, QUIET_PROJECT]);
  });

  test("a quiet project still has a scan every few minutes", async () => {
    answerProjectReads(SecurityLogSourceService, [
      {
        projectId: QUIET_PROJECT,
        readThrough: READ_THROUGH,
        lastTurnAt: new Date(
          NOW.getTime() - SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS,
        ),
      },
    ]);
    answerArrivals({ [AnalyticsTableName.Log]: stampsOf({}) });
    const enqueue: SpyInstance<typeof SecurityProjectWork.enqueueProjects> =
      jest.spyOn(SecurityProjectWork, "enqueueProjects").mockResolvedValue(1);

    await SecurityLogScanner.enqueueProjectsWithEnabledSources(NOW);

    expect(queued(enqueue)).toEqual([QUIET_PROJECT]);
  });
});

/*
 * Each kind of record "Your logs" reads has a health of its own on
 * Connections: when the scan last found one. The scan keeps that in its
 * result, kind by kind, carried from one scan to the next.
 */
describe("SecurityLogScanner.scanSource - when each kind was last found", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("stamps each kind this scan found with the scan's time", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    install([
      ...logs(2, startAt, 20, SSH_LINES.failedPasswordInvalidUser),
      ...logs(1, startAt, 30, SUDO_LINES.commandRun),
    ]);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
    );

    expect(result.lastFoundAtByFormat).toEqual({
      [SecurityLogFormat.SshSignIn]: NOW.toISOString(),
      [SecurityLogFormat.Sudo]: NOW.toISOString(),
    });
  });

  test("keeps when the kinds this scan did not find were found before", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const installed: Installed = install([
      ...logs(1, startAt, 20, SSH_LINES.failedPasswordInvalidUser),
    ]);
    const earlier: string = "2026-10-15T08:00:00.000Z";

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString(), {
        lastFoundAtByFormat: {
          [SecurityLogFormat.SshSignIn]: earlier,
          [SecurityLogFormat.WindowsEvents]: earlier,
        },
      }),
    );

    expect(result.lastFoundAtByFormat).toEqual({
      [SecurityLogFormat.SshSignIn]: NOW.toISOString(),
      [SecurityLogFormat.WindowsEvents]: earlier,
    });
    expect(
      (installed.updates[0]!["lastScanResult"] as JSONObject)[
        "lastFoundAtByFormat"
      ],
    ).toEqual(result.lastFoundAtByFormat);
  });

  test("a quiet scan keeps every earlier time", async () => {
    install([]);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -2).toISOString(), {
        lastFoundAtByFormat: {
          [SecurityLogFormat.Cef]: "2026-10-18T00:00:00.000Z",
        },
      }),
    );

    expect(result.lastFoundAtByFormat).toEqual({
      [SecurityLogFormat.Cef]: "2026-10-18T00:00:00.000Z",
    });
  });

  test("leaves out a stored kind it does not know and a time it cannot read", async () => {
    install([]);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -2).toISOString(), {
        lastFoundAtByFormat: {
          "not-a-format": "2026-10-18T00:00:00.000Z",
          [SecurityLogFormat.Leef]: "yesterday",
          [SecurityLogFormat.Sudo]: 12,
        },
      }),
    );

    expect(result.lastFoundAtByFormat).toEqual({});
  });

  test("a Windows event a shipper sent is read through the scan, and counted under its kind", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const installed: Installed = install(
      logs(
        1,
        startAt,
        20,
        JSON.stringify({
          EventID: 4625,
          SourceName: "Microsoft-Windows-Security-Auditing",
          Channel: "Security",
          Hostname: "WIN-01",
          TargetUserName: "alice",
          LogonType: "3",
          IpAddress: "203.0.113.7",
          SubStatus: "0xc000006a",
        }),
      ),
    );

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
    );

    expect(result.byFormat).toEqual({ [SecurityLogFormat.WindowsEvents]: 1 });
    expect(installed.inserted[0]!["className"]).toBe("Authentication");
    expect(installed.inserted[0]!["productName"]).toBe("Windows");
  });
});

/*
 * A threat a security product wrote in the logs opens a case, as its alert
 * through a connection does (SecurityCase/SecurityLogCases.ts): the scan
 * hands the events it stored, with Your logs' Open Cases From Severity, and
 * keeps one limit for the whole scan, however many pages it reads.
 */
describe("SecurityLogScanner.scanSource - threats open cases", () => {
  let signals: Array<SecurityDetectionSignal>;
  let risks: Array<SecurityRiskFinding>;
  let ingestCalls: number;

  function installCases(): void {
    signals = [];
    risks = [];
    ingestCalls = 0;

    jest
      .spyOn(SecurityCaseIngest, "recordDetections")
      .mockImplementation(async (sent: Array<SecurityDetectionSignal>) => {
        ingestCalls++;
        signals.push(...sent);
        return {
          casesOpened: 1,
          detectionsAdded: sent.length,
          detectionsRepeated: 0,
        };
      });
    jest.spyOn(SecurityEntityRiskRecorder, "record").mockImplementation((async (
      findings: Array<SecurityRiskFinding>,
    ) => {
      risks.push(...findings);
      return { entitiesUpdated: findings.length, riskCasesRaised: 0 };
    }) as never);
  }

  function withThreshold(
    model: SecurityLogSource,
    value: string | undefined,
  ): SecurityLogSource {
    if (value !== undefined) {
      model.caseMinimumSeverity = value;
    }

    return model;
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a firewall's threat at or above Open Cases From opens a case; its blocked connections and lower threats do not", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    install([
      ...logs(1, startAt, 20, PAN_LINES.threatVulnerability),
      ...logs(1, startAt, 30, PAN_LINES.trafficDeny),
      ...logs(1, startAt, 40, FORTIGATE_LINES.virus),
      ...logs(1, startAt, 50, SSH_LINES.failedPasswordInvalidUser),
    ]);
    installCases();

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      withThreshold(source(startAt.toISOString()), "High"),
    );

    expect(result.eventsFound).toBe(4);
    expect(signals).toHaveLength(1);
    expect(signals[0]).toMatchObject({
      projectId: PROJECT_ID,
      source: SecurityDetectionSource.ConnectedProduct,
      fingerprint: "logs:panos:012801000000:THREAT:7000001234",
      title: "Apache Log4j Remote Code Execution Vulnerability — 203.0.113.7",
      severity: "Critical",
    });
    // Both threats add risk; the Medium one below the threshold too.
    expect(risks).toHaveLength(2);
    expect(result.casesOpened).toBe(1);
  });

  test("Never - an empty threshold - opens none, and a source read without it opens none either", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    install(logs(2, startAt, 20, PAN_LINES.threatVulnerability));
    installCases();

    const never: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      withThreshold(source(startAt.toISOString()), ""),
    );
    const unread: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
    );

    expect(signals).toEqual([]);
    expect(never.casesOpened).toBe(0);
    expect(unread.casesOpened).toBe(0);
    expect(never.eventsFound).toBe(2);
  });

  test("one limit for the whole scan, across its pages", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    // Ten a second, from a second after the cursor: every one inside the window.
    install(
      logs(
        LOG_SCAN_PAGE_SIZE + 300,
        OneUptimeDate.addRemoveSeconds(startAt, 1),
        0.1,
        PAN_LINES.threatSpyware,
      ),
    );
    installCases();

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      withThreshold(source(startAt.toISOString()), "High"),
    );

    expect(result.eventsFound).toBe(LOG_SCAN_PAGE_SIZE + 300);
    expect(signals).toHaveLength(LOG_THREATS_PER_SCAN_LIMIT);
    // The first page sent the limit; the second sent nothing more.
    expect(ingestCalls).toBe(1);
    expect(result.casesOpened).toBe(1);
  });

  test("cases that cannot be opened never fail the scan or hold its cursor back", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const installed: Installed = install(
      logs(1, startAt, 20, PAN_LINES.threatVulnerability),
    );
    jest
      .spyOn(SecurityCaseIngest, "recordDetections")
      .mockRejectedValue(new Error("queue unavailable"));
    jest
      .spyOn(SecurityEntityRiskRecorder, "record")
      .mockResolvedValue({ entitiesUpdated: 0, riskCasesRaised: 0 } as never);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      withThreshold(source(startAt.toISOString()), "High"),
    );

    expect(result.eventsFound).toBe(1);
    expect(result.casesOpened).toBe(0);
    expect(installed.updates[0]!["cursor"]).toBe(UNTIL.toISOString());
    expect(installed.updates[0]!["lastError"]).toBeNull();
  });
});

/*
 * A Microsoft Entra ID record Your logs reads from what an Azure diagnostic
 * setting exported is the same record its connection reads from Graph: it
 * is stored once, whichever way reads it first (SecurityEventStoreOnce) -
 * looked up under the product's lock, inserted synchronously, and counted
 * only when Your logs stored it.
 */
describe("SecurityLogScanner.scanSource - a record another way stores too", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  function exportLine(id: string): string {
    return JSON.stringify({
      records: [
        entraExport(
          "SignInLogs",
          entraFailedSignIn({ id, createdDateTime: "2026-10-19T11:58:00Z" }),
        ),
      ],
    });
  }

  function installLock(): Array<string> {
    const keys: Array<string> = [];

    jest.spyOn(Semaphore, "lock").mockImplementation((async (data: {
      key: string;
    }) => {
      keys.push(data.key);
      return {};
    }) as never);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);

    return keys;
  }

  test("a sign-in the connection stored already is skipped and not counted; a new one is stored, synchronously", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    const installed: Installed = install([
      ...logs(1, startAt, 20, exportLine("already-imported")),
      ...logs(1, startAt, 30, exportLine("only-in-the-logs")),
      ...logs(1, startAt, 40, SSH_LINES.failedPasswordInvalidUser),
    ]);
    const keys: Array<string> = installLock();
    const insert: SpyInstance<typeof SecurityEventService.insertJsonRows> =
      jest.mocked(SecurityEventService.insertJsonRows) as never;
    const lookUp: SpyInstance<
      typeof SecurityEventDedupe.findExistingEventUids
    > = jest
      .spyOn(SecurityEventDedupe, "findExistingEventUids")
      .mockResolvedValue(new Set(["entra:signin:already-imported"]));

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
    );

    // The SSH sign-in and the new Entra one; the one stored before is not counted.
    expect(result.eventsFound).toBe(2);
    expect(result.byFormat).toEqual({
      [SecurityLogFormat.SshSignIn]: 1,
      [SecurityLogFormat.AzureActivity]: 1,
    });
    expect(
      installed.inserted.map((row: JSONObject): unknown => {
        return row["eventUid"];
      }),
    ).toEqual(expect.arrayContaining(["entra:signin:only-in-the-logs"]));
    expect(
      installed.inserted.some((row: JSONObject): boolean => {
        return row["eventUid"] === "entra:signin:already-imported";
      }),
    ).toBe(false);
    expect(lookUp.mock.calls[0]![0]).toMatchObject({
      vendorName: "Microsoft",
      productName: "Microsoft Entra ID",
      ids: ["entra:signin:already-imported", "entra:signin:only-in-the-logs"],
    });
    // Under the lock the connection takes, and written before it is released.
    expect(keys).toEqual([`${PROJECT_ID.toString()}:microsoft-entra-id`]);
    expect(
      insert.mock.calls.some((call: Array<unknown>): boolean => {
        return (
          JSON.stringify(call[1] || {}) ===
          JSON.stringify({
            clickhouseSettings: { async_insert: 0, insert_distributed_sync: 1 },
          })
        );
      }),
    ).toBe(true);
  });

  test("a read with nothing another way stores takes no lock and looks nothing up", async () => {
    const startAt: Date = OneUptimeDate.addRemoveMinutes(NOW, -3);
    install(logs(2, startAt, 20, SSH_LINES.failedPasswordInvalidUser));
    const keys: Array<string> = installLock();
    const lookUp: SpyInstance<
      typeof SecurityEventDedupe.findExistingEventUids
    > = jest.spyOn(SecurityEventDedupe, "findExistingEventUids");

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(startAt.toISOString()),
    );

    expect(result.eventsFound).toBe(2);
    expect(keys).toEqual([]);
    expect(lookUp).not.toHaveBeenCalled();
  });
});

/*
 * #10431: a brute force floods the project's logs, the flood uses up its
 * daily logs budget, and what is sent after that is refused at the door -
 * never stored, so never read here. Each scan reads the budget's own
 * counters and keeps, on its result, when it was used up, whose budget it
 * was and how much it refused, from scan to scan: Security Events says what
 * it could not see instead of looking quiet for it.
 */
describe("SecurityLogScanner.scanSource: during an attack that uses up the logs budget", () => {
  const EXHAUSTED_AT: string = "2026-10-19T11:58:30.000Z";

  afterEach(() => {
    jest.restoreAllMocks();
    RefusedTelemetryReader.clearCache();
  });

  const logsSignal: (
    data: Partial<TelemetryIngestionBudgetSignalStatus>,
  ) => TelemetryIngestionBudgetSignalStatus = (
    data: Partial<TelemetryIngestionBudgetSignalStatus>,
  ): TelemetryIngestionBudgetSignalStatus => {
    return {
      signal: ProductType.Logs,
      dailyBudgetBytes: 10_000_000,
      dailyBudgetSource: null,
      rateLimitBytesPerSecond: 100_000,
      rateLimitSource: null,
      usedBytes: 10_000_000,
      droppedBytes: 0,
      droppedRequests: 0,
      throttledRequests: 0,
      percentUsed: 100,
      state: TelemetryIngestionBudgetState.Exhausted,
      warningCrossedAt: null,
      exhaustedAt: EXHAUSTED_AT,
      ...data,
    };
  };

  // The project's budgets as the status reader answers on a budget day.
  const budgets: (data: {
    day: string;
    logs: Partial<TelemetryIngestionBudgetSignalStatus>;
    key?: Partial<TelemetryIngestionBudgetSignalStatus> | undefined;
  }) => TelemetryIngestionBudgetStatus = (data: {
    day: string;
    logs: Partial<TelemetryIngestionBudgetSignalStatus>;
    key?: Partial<TelemetryIngestionBudgetSignalStatus> | undefined;
  }): TelemetryIngestionBudgetStatus => {
    const startsAt: Date = new Date(`${data.day}T00:00:00.000Z`);

    return {
      dayStartsAt: startsAt.toISOString(),
      resetsAt: OneUptimeDate.addRemoveDays(startsAt, 1).toISOString(),
      resetTime: "00:00",
      timezone: "UTC",
      warningPercent: 80,
      countersAvailable: true,
      project: {
        scope: TelemetryIngestionBudgetScope.Project,
        signals: [logsSignal(data.logs)],
      },
      ingestionKeys: data.key
        ? [
            {
              scope: TelemetryIngestionBudgetScope.IngestionKey,
              ingestionKeyId: "0192f1a0-0000-7000-8000-00000000k101",
              ingestionKeyName: "Edge collector",
              signals: [logsSignal(data.key)],
            },
          ]
        : [],
      teamsAndLabels: [],
    };
  };

  // The budget counters each scan reads, one answer per scan.
  const counters: (
    statuses: Array<TelemetryIngestionBudgetStatus>,
  ) => ReturnType<typeof jest.spyOn> = (
    statuses: Array<TelemetryIngestionBudgetStatus>,
  ): ReturnType<typeof jest.spyOn> => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);

    const read: ReturnType<typeof jest.spyOn> = jest.spyOn(
      TelemetryIngestionBudgetStatusReader,
      "getProjectStatus",
    );

    for (const status of statuses) {
      read.mockResolvedValueOnce(status);
    }

    return read;
  };

  // The next scan, a minute (or more) later, from what the last one kept.
  const scanAgain: (data: {
    at: Date;
    previous: JSONObject;
  }) => Promise<SecurityLogScanResult> = async (data: {
    at: Date;
    previous: JSONObject;
  }): Promise<SecurityLogScanResult> => {
    RefusedTelemetryReader.clearCache();
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(data.at);

    return SecurityLogScanner.scanSource(
      source(String(data.previous["scannedTo"]), data.previous),
    );
  };

  test("keeps when the budget was used up, whose it was and what it refused - and carries it to the next scan", async () => {
    // The brute force's first lines got in before the budget was used up.
    const installed: Installed = install(
      logs(
        3,
        OneUptimeDate.addRemoveMinutes(NOW, -5),
        60,
        SSH_LINES.failedPasswordRoot,
      ),
    );
    const read: ReturnType<typeof jest.spyOn> = counters([
      budgets({
        day: "2026-10-19",
        logs: { droppedBytes: 4096, droppedRequests: 30 },
      }),
      budgets({
        day: "2026-10-19",
        logs: { droppedBytes: 10240, droppedRequests: 80 },
      }),
    ]);

    const first: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -5).toISOString()),
    );

    // What got in is read as ever.
    expect(first.eventsFound).toBe(3);

    // What did not is said, on the result.
    const refusedFirst: RefusedTelemetry = {
      signal: ProductType.Logs,
      kind: RefusedTelemetryKind.BudgetUsedUp,
      scope: TelemetryIngestionBudgetScope.Project,
      scopeId: PROJECT_ID.toString(),
      scopeName: "",
      from: EXHAUSTED_AT,
      to: null,
      refusedBytes: 4096,
      refusedRequests: 30,
    };
    expect(first.refusedTelemetry).toEqual([refusedFirst]);
    expect(first.refusedTelemetryObservation?.observedAt).toBe(
      NOW.toISOString(),
    );

    // Read as the ingest gate decides, through the status reader.
    expect(read.mock.calls[0]![0]).toEqual(
      expect.objectContaining({
        projectId: PROJECT_ID,
        readsSettingsAsIngestDoes: true,
      }),
    );

    // Kept on the source, where the next scan, the setup and a retrohunt read it.
    const kept: JSONObject = installed.updates[0]![
      "lastScanResult"
    ] as JSONObject;
    expect(readRefusedTelemetryRecord(kept).refusals).toEqual([refusedFirst]);

    const second: SecurityLogScanResult = await scanAgain({
      at: OneUptimeDate.addRemoveMinutes(NOW, 1),
      previous: kept,
    });

    // Still used up: the same stretch, with what was refused since added.
    expect(second.refusedTelemetry).toEqual([
      { ...refusedFirst, refusedBytes: 10240, refusedRequests: 80 },
    ]);
    // Nothing new was stored: the attack's later lines were refused.
    expect(second.eventsFound).toBe(0);
  });

  test("the stretch ends at the reset of the day it was used up in", async () => {
    install([]);
    counters([
      budgets({
        day: "2026-10-19",
        logs: { droppedBytes: 4096, droppedRequests: 30 },
      }),
      budgets({
        day: "2026-10-20",
        logs: {
          usedBytes: 120,
          percentUsed: 0,
          state: TelemetryIngestionBudgetState.Ok,
          exhaustedAt: null,
        },
      }),
    ]);

    const first: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -1).toISOString()),
    );
    const afterReset: SecurityLogScanResult = await scanAgain({
      at: new Date("2026-10-20T00:01:00.000Z"),
      previous: first as unknown as JSONObject,
    });

    expect(afterReset.refusedTelemetry).toEqual([
      expect.objectContaining({
        from: EXHAUSTED_AT,
        to: "2026-10-20T00:00:00.000Z",
        refusedRequests: 30,
      }),
    ]);
  });

  test("a rate that throttles the flood is kept between the scans it happened between", async () => {
    install([]);

    const underBudget: Partial<TelemetryIngestionBudgetSignalStatus> = {
      usedBytes: 100,
      percentUsed: 0,
      state: TelemetryIngestionBudgetState.Ok,
      exhaustedAt: null,
    };

    counters([
      budgets({ day: "2026-10-19", logs: underBudget }),
      budgets({
        day: "2026-10-19",
        logs: { ...underBudget, throttledRequests: 250 },
      }),
    ]);

    const first: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -1).toISOString()),
    );

    expect(first.refusedTelemetry).toEqual([]);

    const second: SecurityLogScanResult = await scanAgain({
      at: OneUptimeDate.addRemoveMinutes(NOW, 1),
      previous: first as unknown as JSONObject,
    });

    expect(second.refusedTelemetry).toEqual([
      {
        signal: ProductType.Logs,
        kind: RefusedTelemetryKind.RateLimited,
        scope: TelemetryIngestionBudgetScope.Project,
        scopeId: PROJECT_ID.toString(),
        scopeName: "",
        from: NOW.toISOString(),
        to: null,
        refusedBytes: 0,
        refusedRequests: 250,
      },
    ]);
  });

  test("an ingestion key's own budget used up names the key", async () => {
    install([]);
    counters([
      budgets({
        day: "2026-10-19",
        logs: {
          usedBytes: 100,
          percentUsed: 0,
          state: TelemetryIngestionBudgetState.Ok,
          exhaustedAt: null,
        },
        key: { droppedBytes: 512, droppedRequests: 4 },
      }),
    ]);

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -1).toISOString()),
    );

    expect(result.refusedTelemetry).toEqual([
      expect.objectContaining({
        kind: RefusedTelemetryKind.BudgetUsedUp,
        scope: TelemetryIngestionBudgetScope.IngestionKey,
        scopeId: "0192f1a0-0000-7000-8000-00000000k101",
        scopeName: "Edge collector",
        from: EXHAUSTED_AT,
        to: null,
      }),
    ]);
  });

  test("a scan that cannot read the counters keeps what it knew, still going on", async () => {
    install([]);
    counters([
      budgets({
        day: "2026-10-19",
        logs: { droppedBytes: 4096, droppedRequests: 30 },
      }),
    ]).mockRejectedValueOnce(new Error("Postgres is down"));
    jest.spyOn(logger, "warn").mockImplementation((): void => {
      return undefined;
    });

    const first: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -1).toISOString()),
    );
    const second: SecurityLogScanResult = await scanAgain({
      at: OneUptimeDate.addRemoveMinutes(NOW, 1),
      previous: first as unknown as JSONObject,
    });

    expect(second.refusedTelemetry).toEqual(first.refusedTelemetry);
    expect(second.refusedTelemetry[0]!.to).toBeNull();
    // The read before is kept, so the next good read covers the gap.
    expect(second.refusedTelemetryObservation).toEqual(
      first.refusedTelemetryObservation,
    );
  });

  test("without Valkey, nothing is read and nothing is said refused", async () => {
    install([]);
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    const read: ReturnType<typeof jest.spyOn> = jest.spyOn(
      TelemetryIngestionBudgetStatusReader,
      "getProjectStatus",
    );

    const result: SecurityLogScanResult = await SecurityLogScanner.scanSource(
      source(OneUptimeDate.addRemoveMinutes(NOW, -1).toISOString()),
    );

    expect(read).not.toHaveBeenCalled();
    expect(result.refusedTelemetry).toEqual([]);
    expect(result.refusedTelemetryObservation).toBeNull();
  });
});
