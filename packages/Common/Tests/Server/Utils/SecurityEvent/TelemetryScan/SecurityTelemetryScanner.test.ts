import { afterEach, describe, expect, jest, test } from "@jest/globals";
import SecurityTelemetrySource from "../../../../../Models/DatabaseModels/SecurityTelemetrySource";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "../../../../../Server/Services/OpenTelemetryIngestService";
import SecurityEventService from "../../../../../Server/Services/SecurityEventService";
import SecurityTelemetrySourceService from "../../../../../Server/Services/SecurityTelemetrySourceService";
import SecurityEventDedupe, {
  SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
} from "../../../../../Server/Utils/SecurityEvent/SecurityEventDedupe";
import SecurityProjectWork, {
  SecurityProjectWorkLease,
} from "../../../../../Server/Utils/SecurityEvent/SecurityProjectWork";
import AuditLogSecurityScan from "../../../../../Server/Utils/SecurityEvent/TelemetryScan/AuditLogSecurityScan";
import FlowSecurityScan from "../../../../../Server/Utils/SecurityEvent/TelemetryScan/FlowSecurityScan";
import RumSecurityScan from "../../../../../Server/Utils/SecurityEvent/TelemetryScan/RumSecurityScan";
import SecurityTelemetryScanner, {
  SECURITY_TELEMETRY_SCAN_PROJECT_WORK,
  SecurityTelemetryScanResult,
  TELEMETRY_SCAN_MAX_BACKLOG_IN_HOURS,
  TELEMETRY_SCAN_MAX_RECORDS_PER_RUN,
  TELEMETRY_SCAN_ARRIVAL_TABLES,
  TELEMETRY_SCAN_PAGE_SIZE,
  TELEMETRY_SCAN_PLANS,
  getTelemetryStoredTimeRange,
} from "../../../../../Server/Utils/SecurityEvent/TelemetryScan/SecurityTelemetryScanner";
import { SECURITY_DATA_ARRIVAL_TABLES } from "../../../../../Server/Utils/SecurityEvent/SecurityDataArrivals";
import { buildTelemetryScanProjectsStatement } from "../../../../../Server/Utils/SecurityEvent/SecurityProjectReads";
import AnalyticsTableName from "../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import {
  AnsweredProjectReads,
  answerArrivals,
  answerProjectReads,
  stampsOf,
} from "../../../TestingUtils/SecurityProjectReads";
import { TelemetryScanWindow } from "../../../../../Server/Utils/SecurityEvent/TelemetryScan/TelemetryScanStatements";
import {
  TelemetryPageRequest,
  TelemetryWindowRead,
} from "../../../../../Server/Utils/SecurityEvent/TelemetryScan/TelemetryScanTypes";
import { ArrivalPlace } from "../../../../../Server/Utils/SecurityEvent/ArrivalPaging";
import TraceSecurityScan from "../../../../../Server/Utils/SecurityEvent/TelemetryScan/TraceSecurityScan";
import ThreatIntelEnricher from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import OneUptimeDate from "../../../../../Types/Date";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "../../../../../Types/SecurityEvent/OcsfSeverity";
import {
  SecurityTelemetryScannedKind,
  SecurityTelemetrySignal,
  SecurityTelemetrySourceKind,
} from "../../../../../Types/SecurityEvent/SecurityTelemetrySource";
import ServiceType from "../../../../../Types/Telemetry/ServiceType";
import StartAndEndTime from "../../../../../Types/Time/StartAndEndTime";
import { buildTelemetrySecurityEvent } from "../../../../../Utils/SecurityEvent/TelemetryScan/TelemetrySecurityEvent";
import Redis from "../../../../../Server/Infrastructure/Redis";
import RefusedTelemetryReader from "../../../../../Server/Utils/SecurityEvent/RefusedTelemetryReader";
import SecurityAddressVaultLookup from "../../../../../Server/Utils/SecurityEvent/AddressVault/SecurityAddressVaultLookup";
import SecurityRequestTrace from "../../../../../Server/Utils/SecurityEvent/RequestTrace/SecurityRequestTrace";
import ScrubbedClientAddresses from "../../../../../Server/Utils/SecurityEvent/ScrubbedClientAddresses";
import SensitiveFileSiteMemoryStore, {
  SensitiveFileMemoryScan,
} from "../../../../../Server/Utils/SecurityEvent/SensitiveFileSiteMemoryStore";
import SecurityUserVaultLookup from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserVaultLookup";
import { buildTraceWebAttackEvent } from "../../../../../Utils/SecurityEvent/TelemetryScan/TraceSignals";
import TelemetryIngestionBudgetStatusReader from "../../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetStatusReader";
import ProductType from "../../../../../Types/MeteredPlan/ProductType";
import {
  TelemetryIngestionBudgetScope,
  TelemetryIngestionBudgetSignalStatus,
  TelemetryIngestionBudgetState,
  TelemetryIngestionBudgetStatus,
} from "../../../../../Types/Telemetry/TelemetryIngestionBudget";
import {
  RefusedTelemetryKind,
  readRefusedTelemetryRecord,
} from "../../../../../Utils/SecurityEvent/RefusedTelemetry";

/*
 * "Your OneUptime data", end to end with the databases stood in for: which
 * windows a scan reads, how it pages and keeps its place, what it does when
 * it fell far behind or failed, and how what it finds is stored - once,
 * enriched, attributed to its source's own service.
 */

const NOW: Date = new Date("2026-10-27T12:00:00.000Z");
const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-00000000p301",
);
const SOURCE_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-00000000s301",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-00000000e301",
);

function source(
  kind: SecurityTelemetrySourceKind,
  cursor: string,
  lastScanResult?: JSONObject,
): SecurityTelemetrySource {
  const model: SecurityTelemetrySource = new SecurityTelemetrySource();
  model._id = SOURCE_ID.toString();
  model.projectId = PROJECT_ID;
  model.kind = kind;
  model.cursor = cursor;
  model.isEnabled = true;

  if (lastScanResult) {
    model.lastScanResult = lastScanResult;
  }

  return model;
}

function event(eventUid: string): NormalizedSecurityEvent {
  return buildTelemetrySecurityEvent({
    kind: SecurityTelemetrySourceKind.NetworkFlows,
    signal: SecurityTelemetrySignal.PortScan,
    time: new Date("2026-10-27T11:50:00.000Z"),
    eventUid,
    classUid: 4001,
    activityName: "Traffic",
    statusName: "",
    severity: OcsfSeverity.Medium,
    message: "Port scan",
    principalIp: "198.51.100.1",
    attributes: {},
  });
}

// Where a stood-in full page ended: the last span it read.
const PAGE_END: ArrivalPlace = {
  createdAt: new Date("2026-10-27T11:58:41.000Z"),
  keys: ["4bf92f3577b34da6a3ce929d0e0e4736", "00f067aa0ba902b7"],
};

interface Harness {
  // Each read, and where in its window it started (#12358).
  windows: Array<
    TelemetryScanWindow & { offset: number; after: ArrivalPlace | null }
  >;
  inserted: Array<JSONObject>;
  updates: Array<JSONObject>;
}

/*
 * The databases, stood in for. `reads` answers each window read in turn;
 * past its end every read is empty.
 */
function stand(data: {
  reads?: Array<TelemetryWindowRead>;
  existingUids?: Array<string>;
}): Harness {
  const harness: Harness = { windows: [], inserted: [], updates: [] };
  const reads: Array<TelemetryWindowRead> = [...(data.reads || [])];

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

  jest.spyOn(SecurityTelemetryScanner, "readWindow").mockImplementation(
    async (
      input: TelemetryPageRequest & {
        kind: SecurityTelemetrySourceKind;
        window: TelemetryScanWindow;
      },
    ): Promise<TelemetryWindowRead> => {
      harness.windows.push({
        ...input.window,
        offset: input.offset,
        after: input.after || null,
      });

      return (
        reads.shift() || {
          events: [],
          recordsRead: 0,
          pageRows: 0,
          hasMore: false,
          last: null,
        }
      );
    },
  );

  jest.spyOn(OTelIngestService, "telemetryServiceFromName").mockResolvedValue({
    serviceName: "OneUptime Network Flows",
    primaryEntityId: SERVICE_ID,
    primaryEntityType: ServiceType.OpenTelemetry,
    dataRententionInDays: 15,
    serviceRetentionConfig: null,
    serviceRetentionInDays: 15,
    projectRetentionConfig: null,
    projectRetentionInDays: 30,
  } as unknown as TelemetryServiceMetadata);

  jest
    .spyOn(SecurityEventDedupe, "findExistingEventUids")
    .mockResolvedValue(new Set(data.existingUids || []));

  jest
    .spyOn(ThreatIntelEnricher, "enrichNormalizedEvents")
    .mockResolvedValue({ eventsMatched: 0, valuesLookedUp: 0 });

  jest.spyOn(SecurityEventService, "insertJsonRows").mockImplementation((async (
    rows: Array<JSONObject>,
  ) => {
    harness.inserted.push(...rows);
  }) as never);

  jest
    .spyOn(SecurityTelemetrySourceService, "updateOneById")
    .mockImplementation((async (input: { data: JSONObject }) => {
      harness.updates.push(input.data);
    }) as never);

  return harness;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("which windows a scan reads", () => {
  test("a summing kind reads only whole windows, up to its settle time", async () => {
    const harness: Harness = stand({});
    const plan: { settleInSeconds: number; windowInSeconds: number } =
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.NetworkFlows];
    const cursor: Date = new Date(
      NOW.getTime() -
        plan.settleInSeconds * 1000 -
        2.5 * plan.windowInSeconds * 1000,
    );

    const result: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(SecurityTelemetrySourceKind.NetworkFlows, cursor.toISOString()),
      );

    // Two whole windows; the half window waits for the next scan.
    expect(result.windows).toBe(2);
    expect(harness.windows).toHaveLength(2);
    expect(harness.windows[0]!.arrivedAfter).toEqual(cursor);
    expect(
      harness.windows[0]!.arrivedUntil.getTime() -
        harness.windows[0]!.arrivedAfter.getTime(),
    ).toBe(plan.windowInSeconds * 1000);
    expect(harness.windows[1]!.arrivedAfter).toEqual(
      harness.windows[0]!.arrivedUntil,
    );
    // Data that happened up to an hour before it arrived is still read.
    expect(harness.windows[0]!.happenedAfter).toEqual(
      new Date(cursor.getTime() - 60 * 60 * 1000),
    );
    expect(harness.updates[0]!["cursor"]).toBe(
      harness.windows[1]!.arrivedUntil.toISOString(),
    );
  });

  test("traces read up to the present, a part window included", async () => {
    const harness: Harness = stand({});
    const settle: number =
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.Traces].settleInSeconds;
    const cursor: Date = new Date(NOW.getTime() - settle * 1000 - 90 * 1000);

    await SecurityTelemetryScanner.scanSource(
      source(SecurityTelemetrySourceKind.Traces, cursor.toISOString()),
    );

    expect(harness.windows).toHaveLength(1);
    expect(harness.windows[0]!.arrivedUntil).toEqual(
      new Date(NOW.getTime() - settle * 1000),
    );
  });

  test("traces settle longer than the log scan, so it reports a logged request first", () => {
    expect(
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.Traces].settleInSeconds,
    ).toBeGreaterThan(15);
  });

  test("a source that fell more than a day behind starts again from there, and says so", async () => {
    const harness: Harness = stand({});
    const cursor: Date = new Date(NOW.getTime() - 3 * 24 * 60 * 60 * 1000);

    const result: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(SecurityTelemetrySourceKind.AuditLog, cursor.toISOString()),
      );

    expect(result.skippedBacklog).toBe(true);
    expect(result.skippedFrom).toBe(cursor.toISOString());
    expect(result.skippedTo).toBe(
      new Date(
        NOW.getTime() - TELEMETRY_SCAN_MAX_BACKLOG_IN_HOURS * 60 * 60 * 1000,
      ).toISOString(),
    );
    expect(harness.windows[0]!.arrivedAfter.toISOString()).toBe(
      result.skippedTo,
    );
  });
});

describe("paging through a window", () => {
  const settle: number =
    TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.Traces].settleInSeconds;
  const cursor: string = new Date(
    NOW.getTime() - settle * 1000 - 60 * 1000,
  ).toISOString();

  // A lease with time for this many pages.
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

  function fullPage(last: ArrivalPlace | null): TelemetryWindowRead {
    return {
      events: [],
      recordsRead: TELEMETRY_SCAN_PAGE_SIZE,
      pageRows: TELEMETRY_SCAN_PAGE_SIZE,
      hasMore: true,
      last,
    };
  }

  test("a full page reads the next one, from the row after its last", async () => {
    const harness: Harness = stand({
      reads: [
        fullPage(PAGE_END),
        {
          events: [],
          recordsRead: 10,
          pageRows: 10,
          hasMore: false,
          last: null,
        },
      ],
    });

    await SecurityTelemetryScanner.scanSource(
      source(SecurityTelemetrySourceKind.Traces, cursor),
    );

    // #12358: by where the page before ended - never an offset into the window, read up to again.
    expect(
      harness.windows.map(
        (window: {
          offset: number;
          after: ArrivalPlace | null;
        }): [number, ArrivalPlace | null] => {
          return [window.offset, window.after];
        },
      ),
    ).toEqual([
      [0, null],
      [0, PAGE_END],
    ]);
  });

  test("each page goes on from the last row of the page before it", async () => {
    const second: ArrivalPlace = {
      createdAt: new Date("2026-10-27T11:58:50.000Z"),
      keys: ["5bf92f3577b34da6a3ce929d0e0e4736", "01f067aa0ba902b7"],
    };
    const harness: Harness = stand({
      reads: [fullPage(PAGE_END), fullPage(second)],
    });

    const result: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(SecurityTelemetrySourceKind.Traces, cursor),
      );

    expect(
      harness.windows.map(
        (window: { after: ArrivalPlace | null }): ArrivalPlace | null => {
          return window.after;
        },
      ),
    ).toEqual([null, PAGE_END, second]);
    expect(result.recordsRead).toBe(TELEMETRY_SCAN_PAGE_SIZE * 2);
    expect(result.partialWindowStart).toBe("");
  });

  test("a scan out of its budget keeps its place - the last row it read - and the next goes on from it", async () => {
    const first: Harness = stand({ reads: [fullPage(PAGE_END)] });

    const stopped: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(SecurityTelemetrySourceKind.Traces, cursor),
        leaseFor(1),
      );

    expect(stopped.partialWindowStart).toBe(cursor);
    expect(stopped.partialWindowProcessed).toBe(TELEMETRY_SCAN_PAGE_SIZE);
    expect(stopped.partialWindowLastArrivedAt).toBe(
      PAGE_END.createdAt.toISOString(),
    );
    expect(stopped.partialWindowLastKeys).toEqual(PAGE_END.keys);
    expect(first.updates[0]!["cursor"]).toBe(cursor);
    // As it is kept: what the next scan reads back.
    expect(first.updates[0]!["lastScanResult"]).toMatchObject({
      partialWindowStart: cursor,
      partialWindowProcessed: TELEMETRY_SCAN_PAGE_SIZE,
      partialWindowLastArrivedAt: PAGE_END.createdAt.toISOString(),
      partialWindowLastKeys: PAGE_END.keys,
    });

    jest.restoreAllMocks();

    const second: Harness = stand({});

    const resumed: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(
          SecurityTelemetrySourceKind.Traces,
          cursor,
          first.updates[0]!["lastScanResult"] as JSONObject,
        ),
      );

    expect(second.windows[0]!.after).toEqual(PAGE_END);
    expect(second.windows[0]!.offset).toBe(0);
    expect(resumed.partialWindowStart).toBe("");
    expect(resumed.partialWindowLastKeys).toEqual([]);
  });

  test("a scan stopped twice in one window counts every row of it, and keeps the last of the second stop", async () => {
    const later: ArrivalPlace = {
      createdAt: new Date("2026-10-27T11:58:55.000Z"),
      keys: ["6bf92f3577b34da6a3ce929d0e0e4736", "02f067aa0ba902b7"],
    };

    stand({ reads: [fullPage(later)] });

    const stopped: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(SecurityTelemetrySourceKind.Traces, cursor, {
          partialWindowStart: cursor,
          partialWindowProcessed: TELEMETRY_SCAN_PAGE_SIZE,
          partialWindowLastArrivedAt: PAGE_END.createdAt.toISOString(),
          partialWindowLastKeys: PAGE_END.keys,
        }),
        leaseFor(1),
      );

    expect(stopped.partialWindowProcessed).toBe(TELEMETRY_SCAN_PAGE_SIZE * 2);
    expect(stopped.partialWindowLastArrivedAt).toBe(
      later.createdAt.toISOString(),
    );
    expect(stopped.partialWindowLastKeys).toEqual(later.keys);
  });

  test("a place a scan from before #12358 kept as a count is gone on from once, by passing over the rows it counted", async () => {
    const harness: Harness = stand({ reads: [fullPage(PAGE_END)] });

    await SecurityTelemetryScanner.scanSource(
      source(SecurityTelemetrySourceKind.Traces, cursor, {
        partialWindowStart: cursor,
        partialWindowProcessed: TELEMETRY_SCAN_PAGE_SIZE,
      }),
    );

    // The window's first page passes over them; the next starts after its last row.
    expect(
      harness.windows.map(
        (window: {
          offset: number;
          after: ArrivalPlace | null;
        }): [number, ArrivalPlace | null] => {
          return [window.offset, window.after];
        },
      ),
    ).toEqual([
      [TELEMETRY_SCAN_PAGE_SIZE, null],
      [0, PAGE_END],
    ]);
  });

  test("a place kept for another window is not gone on from", async () => {
    const harness: Harness = stand({});

    await SecurityTelemetryScanner.scanSource(
      source(SecurityTelemetrySourceKind.Traces, cursor, {
        partialWindowStart: new Date(
          new Date(cursor).getTime() - 60 * 1000,
        ).toISOString(),
        partialWindowProcessed: TELEMETRY_SCAN_PAGE_SIZE,
        partialWindowLastArrivedAt: PAGE_END.createdAt.toISOString(),
        partialWindowLastKeys: PAGE_END.keys,
      }),
    );

    expect(harness.windows[0]!.after).toBeNull();
    expect(harness.windows[0]!.offset).toBe(0);
  });

  test("a full page that does not say where it ended fails the scan, rather than read the page again", async () => {
    const harness: Harness = stand({ reads: [fullPage(null)] });

    await expect(
      SecurityTelemetryScanner.scanSource(
        source(SecurityTelemetrySourceKind.Traces, cursor),
      ),
    ).rejects.toThrow("came back full but did not say where it ended");

    // Read once, and the cursor not moved past the window.
    expect(harness.windows).toHaveLength(1);
    expect(harness.updates).toEqual([]);
  });

  test("a run reads at most its record budget", () => {
    expect(TELEMETRY_SCAN_MAX_RECORDS_PER_RUN).toBeGreaterThanOrEqual(
      TELEMETRY_SCAN_PAGE_SIZE,
    );
  });
});

describe("what a scan stores", () => {
  test("each event once, enriched, attributed to its source's service, and counted by signal", async () => {
    const harness: Harness = stand({
      reads: [
        {
          events: [event("a"), event("a"), event("b"), event("known")],
          recordsRead: 3,
          pageRows: 0,
          hasMore: false,
          last: null,
        },
      ],
      existingUids: ["known"],
    });
    const plan: { settleInSeconds: number; windowInSeconds: number } =
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.NetworkFlows];

    const result: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(
          SecurityTelemetrySourceKind.NetworkFlows,
          new Date(
            NOW.getTime() -
              plan.settleInSeconds * 1000 -
              plan.windowInSeconds * 1000,
          ).toISOString(),
        ),
      );

    expect(
      harness.inserted.map((row: JSONObject): unknown => {
        return row["eventUid"];
      }),
    ).toEqual(["a", "b"]);
    expect(harness.inserted[0]!["primaryEntityId"]).toBe(SERVICE_ID.toString());
    expect(result.eventsFound).toBe(2);
    expect(result.bySignal).toEqual({ "port-scan": 2 });
    expect(harness.updates[0]!["lastEventFoundAt"]).toEqual(NOW);
    expect(OTelIngestService.telemetryServiceFromName).toHaveBeenCalledWith({
      serviceName: "OneUptime Network Flows",
      projectId: PROJECT_ID,
    });
    expect(SecurityEventDedupe.findExistingEventUids).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        vendorName: "OneUptime",
        productName: "OneUptime Network Flows",
        ids: ["a", "b", "known"],
      }),
    );

    /*
     * Looked for over the window the flows were read from (#12238): a
     * finding's id names that window, and a copy of it has a time of
     * something that happened in it - never across everything kept.
     */
    const lookup: { storedBetween: Map<string, StartAndEndTime> } = (
      SecurityEventDedupe.findExistingEventUids as unknown as jest.Mock
    ).mock.calls[0]![0] as { storedBetween: Map<string, StartAndEndTime> };
    expect(lookup.storedBetween.get("a")).toEqual({
      startTime: new Date(
        harness.windows[0]!.happenedAfter.getTime() -
          SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
      ),
      endTime: new Date(
        harness.windows[0]!.arrivedUntil.getTime() +
          SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
      ),
    });
  });

  /*
   * OneUptime's own probes doing what they are set to do (#10429): their
   * traffic is stored, so it stays visible, but it is set aside - never a
   * security event found, and the source never says it found one for it.
   */
  test("OneUptime's own probe traffic is stored and counted apart, never as found", async () => {
    const probeTraffic: (eventUid: string) => NormalizedSecurityEvent = (
      eventUid: string,
    ): NormalizedSecurityEvent => {
      return buildTelemetrySecurityEvent({
        kind: SecurityTelemetrySourceKind.NetworkFlows,
        signal: SecurityTelemetrySignal.OneUptimeProbeTraffic,
        time: new Date("2026-10-27T11:50:00.000Z"),
        eventUid,
        classUid: 4001,
        activityName: "Traffic",
        statusName: "",
        severity: OcsfSeverity.Informational,
        message: "OneUptime's own probe traffic",
        principalIp: "10.0.0.250",
        attributes: {},
      });
    };
    const plan: { settleInSeconds: number; windowInSeconds: number } =
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.NetworkFlows];
    const cursor: string = new Date(
      NOW.getTime() - plan.settleInSeconds * 1000 - plan.windowInSeconds * 1000,
    ).toISOString();

    const onlyOwn: Harness = stand({
      reads: [
        {
          events: [probeTraffic("own-1"), probeTraffic("own-2")],
          recordsRead: 2,
          pageRows: 0,
          hasMore: false,
          last: null,
        },
      ],
    });

    const setAside: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(SecurityTelemetrySourceKind.NetworkFlows, cursor),
      );

    expect(
      onlyOwn.inserted.map((row: JSONObject): unknown => {
        return row["eventUid"];
      }),
    ).toEqual(["own-1", "own-2"]);
    expect(setAside.eventsFound).toBe(0);
    expect(setAside.bySignal).toEqual({});
    expect(setAside.setAsideBySignal).toEqual({
      "oneuptime-probe-traffic": 2,
    });
    // The source does not say it found a security event.
    expect(onlyOwn.updates[0]!["lastEventFoundAt"]).toBeUndefined();
    expect(
      (onlyOwn.updates[0]!["lastScanResult"] as JSONObject)["setAsideBySignal"],
    ).toEqual({ "oneuptime-probe-traffic": 2 });

    jest.restoreAllMocks();

    const both: Harness = stand({
      reads: [
        {
          events: [probeTraffic("own-3"), event("scan-1")],
          recordsRead: 2,
          pageRows: 0,
          hasMore: false,
          last: null,
        },
      ],
    });

    const mixed: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(SecurityTelemetrySourceKind.NetworkFlows, cursor),
      );

    expect(mixed.eventsFound).toBe(1);
    expect(mixed.bySignal).toEqual({ "port-scan": 1 });
    expect(mixed.setAsideBySignal).toEqual({ "oneuptime-probe-traffic": 1 });
    expect(both.updates[0]!["lastEventFoundAt"]).toEqual(NOW);
  });

  test("a window that finds nothing stores nothing, and asks for no service", async () => {
    const harness: Harness = stand({});
    const plan: { settleInSeconds: number; windowInSeconds: number } =
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.RumSessions];

    await SecurityTelemetryScanner.scanSource(
      source(
        SecurityTelemetrySourceKind.RumSessions,
        new Date(
          NOW.getTime() -
            plan.settleInSeconds * 1000 -
            plan.windowInSeconds * 1000,
        ).toISOString(),
      ),
    );

    expect(harness.inserted).toEqual([]);
    expect(OTelIngestService.telemetryServiceFromName).not.toHaveBeenCalled();
    expect(harness.updates[0]!["lastError"]).toBeNull();
  });

  test("a trace's events are prepared - followed into their requests - before they are stored", async () => {
    stand({
      reads: [
        {
          events: [event("t1")],
          recordsRead: 1,
          pageRows: 1,
          hasMore: false,
          last: null,
        },
      ],
    });
    const prepare: ReturnType<typeof jest.spyOn> = jest
      .spyOn(TraceSecurityScan, "prepareEvents")
      .mockImplementation(
        async (data: {
          events: Array<NormalizedSecurityEvent>;
        }): Promise<Array<NormalizedSecurityEvent>> => {
          return data.events;
        },
      );
    const settle: number =
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.Traces].settleInSeconds;

    await SecurityTelemetryScanner.scanSource(
      source(
        SecurityTelemetrySourceKind.Traces,
        new Date(NOW.getTime() - settle * 1000 - 30 * 1000).toISOString(),
      ),
    );

    expect(prepare).toHaveBeenCalledTimes(1);
  });
});

/*
 * A TRACE'S LONE REQUEST FOR /.env, JUDGED BY WHAT ITS APP ANSWERED BEFORE
 * (#11036): the trace scan hands every page one memory, and keeps it once at
 * its end; a span that recorded only its body's size is judged by it.
 */
describe("what each app answered before, in the trace scan", () => {
  const APP: string = "0192f1a0-0000-7000-8000-0000000d1036";
  let spanNumber: number = 0;

  function span(
    url: string,
    status: string,
    size: string,
  ): NormalizedSecurityEvent {
    spanNumber++;

    return buildTraceWebAttackEvent({
      traceId: `4bf92f3577b34da6a3ce929d0e0e${String(spanNumber).padStart(4, "0")}`,
      spanId: `00f067aa0ba9${String(spanNumber).padStart(4, "0")}`,
      parentSpanId: "",
      sessionId: "",
      name: "GET",
      kind: "SPAN_KIND_SERVER",
      durationMs: 2,
      startTime: new Date(NOW.getTime() - 5 * 60 * 1000),
      serviceId: APP,
      serviceType: "Service",
      isLlmSpan: false,
      llmUserMessagePreview: "",
      llmUserId: "",
      llmSystem: "",
      llmRequestModel: "",
      llmOperation: "",
      attributes: {
        "url.full": url,
        "http.request.method": "GET",
        "http.response.status_code": status,
        "network.peer.address": "198.51.100.23",
        "http.response.body.size": size,
      },
    })!;
  }

  // What prepareEvents does beside the judging, stood in for.
  function standFollowUps(): void {
    jest
      .spyOn(TraceSecurityScan, "leaveRequestsToTheirLogs")
      .mockImplementation(
        async (data: {
          events: Array<NormalizedSecurityEvent>;
        }): Promise<Array<NormalizedSecurityEvent>> => {
          return data.events;
        },
      );
    jest
      .spyOn(SecurityRequestTrace, "followEvents")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(SecurityAddressVaultLookup, "nameHashedAddresses")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(SecurityUserVaultLookup, "nameHashedUsers")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(ScrubbedClientAddresses, "nameScrubRules")
      .mockResolvedValue(undefined as never);
  }

  test("one memory for every page of a trace scan, kept once at its end", async () => {
    stand({
      reads: [
        {
          events: [span("https://shop.example/.git/config", "404", "153")],
          recordsRead: TELEMETRY_SCAN_PAGE_SIZE,
          pageRows: TELEMETRY_SCAN_PAGE_SIZE,
          hasMore: true,
          last: PAGE_END,
        },
        {
          events: [span("https://shop.example/.env", "200", "412")],
          recordsRead: 1,
          pageRows: 1,
          hasMore: false,
          last: null,
        },
      ],
    });
    standFollowUps();
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const prepare: ReturnType<typeof jest.spyOn> = jest.spyOn(
      TraceSecurityScan,
      "prepareEvents",
    );
    const save: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SensitiveFileSiteMemoryStore.prototype,
      "save",
    );
    const settle: number =
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.Traces].settleInSeconds;

    const result: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(
          SecurityTelemetrySourceKind.Traces,
          new Date(NOW.getTime() - settle * 1000 - 60 * 1000).toISOString(),
        ),
      );

    expect(prepare).toHaveBeenCalledTimes(2);

    const memories: Array<unknown> = prepare.mock.calls.map(
      (call: Array<unknown>): unknown => {
        return (call[0] as { siteMemory?: unknown }).siteMemory;
      },
    );

    expect(memories[0]).toBeInstanceOf(SensitiveFileSiteMemoryStore);
    expect(memories[1]).toBe(memories[0]);
    expect(save).toHaveBeenCalledTimes(1);

    // The 404 of the first page decided the .env alone on the second: the file.
    expect(result.eventsFound).toBe(2);
    expect(result.bySignal).toEqual({ [SecurityTelemetrySignal.WebAttack]: 2 });
  });

  test("a scan of another kind keeps no memory of sites", async () => {
    stand({
      reads: [
        {
          events: [event("f1")],
          recordsRead: 1,
          pageRows: 1,
          hasMore: false,
          last: null,
        },
      ],
    });

    const save: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SensitiveFileSiteMemoryStore.prototype,
      "save",
    );
    const plan: { settleInSeconds: number; windowInSeconds: number } =
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.NetworkFlows];

    await SecurityTelemetryScanner.scanSource(
      source(
        SecurityTelemetrySourceKind.NetworkFlows,
        new Date(
          NOW.getTime() -
            plan.settleInSeconds * 1000 -
            plan.windowInSeconds * 1000,
        ).toISOString(),
      ),
    );

    expect(save).not.toHaveBeenCalled();
  });

  test("prepareEvents judges a lone span by what the app answered before - and by its page alone without a memory", async () => {
    standFollowUps();
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const memory: SensitiveFileSiteMemoryStore =
      SensitiveFileSiteMemoryStore.forScan({
        projectId: PROJECT_ID,
        scan: SensitiveFileMemoryScan.Traces,
        now: NOW,
      });

    await TraceSecurityScan.prepareEvents({
      projectId: PROJECT_ID,
      events: [span("https://shop.example/.git/config", "404", "153")],
      siteMemory: memory,
    });

    const lone: () => Array<NormalizedSecurityEvent> =
      (): Array<NormalizedSecurityEvent> => {
        return [span("https://shop.example/.env", "200", "412")];
      };

    expect(
      await TraceSecurityScan.prepareEvents({
        projectId: PROJECT_ID,
        events: lone(),
      }),
    ).toEqual([]);

    const stored: Array<NormalizedSecurityEvent> =
      await TraceSecurityScan.prepareEvents({
        projectId: PROJECT_ID,
        events: lone(),
        siteMemory: memory,
      });

    expect(stored).toHaveLength(1);
    expect(stored[0]!.severityName).toBe(OcsfSeverity.Critical);
    expect(stored[0]!.message).toBe(
      "Sensitive file served: GET https://shop.example/.env → 200",
    );
  });
});

describe("a project's turn", () => {
  test("scans each enabled source, and records a failure on the source rather than throwing", async () => {
    const harness: Harness = stand({});
    const settle: number =
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.Traces].settleInSeconds;

    jest
      .spyOn(SecurityTelemetryScanner, "readWindow")
      .mockRejectedValue(new Error("ClickHouse is away"));
    jest
      .spyOn(SecurityTelemetrySourceService, "findAllBy")
      .mockResolvedValue([
        source(
          SecurityTelemetrySourceKind.Traces,
          new Date(NOW.getTime() - settle * 1000 - 30 * 1000).toISOString(),
        ),
      ] as never);

    await expect(
      SecurityTelemetryScanner.scanProject(PROJECT_ID),
    ).resolves.toBeUndefined();

    expect(harness.updates).toHaveLength(1);
    expect(String(harness.updates[0]!["lastError"])).toContain(
      "ClickHouse is away",
    );
  });

  test("the cron puts in line, in one read, each project with telemetry of a kind that arrived after what its scan read (#12148)", async () => {
    const tracesProject: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const quietProject: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    const readThrough: Date = new Date(NOW.getTime() - 90 * 1000);
    const lastTurnAt: Date = new Date(NOW.getTime() - 30 * 1000);
    const quiet: number = readThrough.getTime() - 10 * 60 * 1000;
    const reads: AnsweredProjectReads = answerProjectReads(
      SecurityTelemetrySourceService,
      [
        // Its audit log is quiet; its spans arrived: due.
        {
          projectId: tracesProject,
          kind: SecurityTelemetrySourceKind.AuditLog,
          readThrough,
          lastTurnAt,
        },
        {
          projectId: tracesProject,
          kind: SecurityTelemetrySourceKind.Traces,
          readThrough,
          lastTurnAt,
        },
        // Spans, flows and sessions all quiet since its scans read: left out.
        {
          projectId: quietProject,
          kind: SecurityTelemetrySourceKind.Traces,
          readThrough,
          lastTurnAt,
        },
        {
          projectId: quietProject,
          kind: SecurityTelemetrySourceKind.NetworkFlows,
          readThrough,
          lastTurnAt,
        },
        {
          projectId: quietProject,
          kind: SecurityTelemetrySourceKind.RumSessions,
          readThrough,
          lastTurnAt,
        },
      ],
    );
    const arrivals: ReturnType<typeof answerArrivals> = answerArrivals({
      [AnalyticsTableName.Span]: stampsOf({
        [tracesProject]: NOW.getTime(),
        [quietProject]: quiet,
      }),
      [AnalyticsTableName.AuditLog]: stampsOf({ [tracesProject]: quiet }),
      [AnalyticsTableName.NetworkFlow]: stampsOf({ [quietProject]: quiet }),
      [AnalyticsTableName.RumSession]: stampsOf({ [quietProject]: quiet }),
    });
    const enqueue: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SecurityProjectWork, "enqueueProjects")
      .mockResolvedValue(1);

    await SecurityTelemetryScanner.enqueueProjectsWithEnabledSources(NOW);

    expect(reads.statements).toEqual([
      buildTelemetryScanProjectsStatement([
        SecurityTelemetrySourceKind.Traces,
        SecurityTelemetrySourceKind.NetworkFlows,
        SecurityTelemetrySourceKind.AuditLog,
        SecurityTelemetrySourceKind.RumSessions,
      ]),
    ]);
    // Each kind's own table, once.
    expect(
      arrivals.mock.calls.map((call: Array<unknown>): unknown => {
        return call[0];
      }),
    ).toEqual([
      AnalyticsTableName.AuditLog,
      AnalyticsTableName.Span,
      AnalyticsTableName.NetworkFlow,
      AnalyticsTableName.RumSession,
    ]);
    expect(enqueue).toHaveBeenCalledWith(
      SECURITY_TELEMETRY_SCAN_PROJECT_WORK,
      [new ObjectID(tracesProject)],
      NOW,
    );
    expect(SECURITY_TELEMETRY_SCAN_PROJECT_WORK.jobName).toBe(
      "SecurityEvents:ScanProjectTelemetry",
    );
  });

  test("each kind the scan reads has the table its arrivals are stamped in", () => {
    expect(TELEMETRY_SCAN_ARRIVAL_TABLES).toEqual({
      [SecurityTelemetrySourceKind.Traces]: AnalyticsTableName.Span,
      [SecurityTelemetrySourceKind.NetworkFlows]:
        AnalyticsTableName.NetworkFlow,
      [SecurityTelemetrySourceKind.AuditLog]: AnalyticsTableName.AuditLog,
      [SecurityTelemetrySourceKind.RumSessions]: AnalyticsTableName.RumSession,
    });
    expect(Object.keys(TELEMETRY_SCAN_ARRIVAL_TABLES).sort()).toEqual(
      Object.keys(TELEMETRY_SCAN_PLANS).sort(),
    );

    for (const table of Object.values(TELEMETRY_SCAN_ARRIVAL_TABLES)) {
      expect(SECURITY_DATA_ARRIVAL_TABLES.has(table)).toBe(true);
    }
  });
});

describe("which reader reads a kind", () => {
  // The kinds the scan reads: cloud audit logs are read with each cloud account's own read.
  test.each<[SecurityTelemetryScannedKind, string]>([
    [SecurityTelemetrySourceKind.Traces, "trace"],
    [SecurityTelemetrySourceKind.NetworkFlows, "flow"],
    [SecurityTelemetrySourceKind.AuditLog, "audit"],
    [SecurityTelemetrySourceKind.RumSessions, "rum"],
  ])("%s", async (kind: SecurityTelemetryScannedKind, reader: string) => {
    const read: TelemetryWindowRead = {
      events: [],
      recordsRead: 0,
      pageRows: 0,
      hasMore: false,
      last: null,
    };
    const spies: Record<string, ReturnType<typeof jest.spyOn>> = {
      trace: jest
        .spyOn(TraceSecurityScan, "readWindow")
        .mockResolvedValue(read),
      flow: jest.spyOn(FlowSecurityScan, "readWindow").mockResolvedValue(read),
      audit: jest
        .spyOn(AuditLogSecurityScan, "readWindow")
        .mockResolvedValue(read),
      rum: jest.spyOn(RumSecurityScan, "readWindow").mockResolvedValue(read),
    };

    await SecurityTelemetryScanner.readWindow({
      kind,
      window: {
        projectId: PROJECT_ID,
        arrivedAfter: NOW,
        arrivedUntil: NOW,
        happenedAfter: NOW,
      },
      offset: 0,
      pageSize: 10,
    });

    for (const [name, spy] of Object.entries(spies)) {
      expect([name, spy.mock.calls.length]).toEqual([
        name,
        name === reader ? 1 : 0,
      ]);
    }
  });
});

/*
 * Cloud audit logs are a kind of "Your OneUptime data" no minute's scan
 * reads: each cloud account's own read brings their records in
 * (CloudAudit/CloudAuditSecurityEvents.ts). A project that turned on only
 * them is never queued, and a turn passes their source by.
 */
describe("cloud audit logs, read with each cloud account's own read", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the cron never queues a project for them alone", async () => {
    const cloudAuditOnly: string = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
    const reads: AnsweredProjectReads = answerProjectReads(
      SecurityTelemetrySourceService,
      [
        // What the statement would never answer: a kind it does not ask for.
        {
          projectId: cloudAuditOnly,
          kind: SecurityTelemetrySourceKind.CloudAudit,
          readThrough: null,
          lastTurnAt: null,
        },
      ],
    );
    answerArrivals({});
    const enqueue: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SecurityProjectWork, "enqueueProjects")
      .mockResolvedValue(0);

    await SecurityTelemetryScanner.enqueueProjectsWithEnabledSources(NOW);

    expect(enqueue).toHaveBeenCalledWith(
      SECURITY_TELEMETRY_SCAN_PROJECT_WORK,
      [],
      NOW,
    );
    // The statement asks for the kinds the scan reads, and no other.
    expect(reads.statements[0]!.params).toEqual([
      Object.keys(TELEMETRY_SCAN_PLANS),
    ]);
    expect(reads.statements[0]!.params[0]).not.toContain(
      SecurityTelemetrySourceKind.CloudAudit,
    );
  });

  test("a turn scans the project's other sources and passes them by", async () => {
    const harness: Harness = stand({});
    const settle: number =
      TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.Traces].settleInSeconds;
    const scanned: Array<string> = [];

    jest
      .spyOn(SecurityTelemetrySourceService, "findAllBy")
      .mockResolvedValue([
        source(SecurityTelemetrySourceKind.CloudAudit, NOW.toISOString()),
        source(
          SecurityTelemetrySourceKind.Traces,
          new Date(NOW.getTime() - settle * 1000 - 30 * 1000).toISOString(),
        ),
      ] as never);
    jest
      .spyOn(SecurityTelemetryScanner, "scanSource")
      .mockImplementation((async (scannedSource: SecurityTelemetrySource) => {
        scanned.push(String(scannedSource.kind));
        return {} as SecurityTelemetryScanResult;
      }) as never);

    await SecurityTelemetryScanner.scanProject(PROJECT_ID);

    expect(scanned).toEqual([SecurityTelemetrySourceKind.Traces]);
    expect(harness.updates).toEqual([]);
  });

  test("asked to scan them anyway, the scan refuses: there is no window of theirs to read", async () => {
    stand({});

    await expect(
      SecurityTelemetryScanner.scanSource(
        source(SecurityTelemetrySourceKind.CloudAudit, NOW.toISOString()),
      ),
    ).rejects.toThrow("not one the telemetry scan reads");
    expect(Object.keys(TELEMETRY_SCAN_PLANS).sort()).toEqual(
      [
        SecurityTelemetrySourceKind.Traces,
        SecurityTelemetrySourceKind.NetworkFlows,
        SecurityTelemetrySourceKind.AuditLog,
        SecurityTelemetrySourceKind.RumSessions,
      ].sort(),
    );
  });
});

/*
 * #10431: the traces a used-up traces budget refused never reach the Span
 * table. The traces' scan reads the budget's counters each turn and keeps
 * what was refused on its result; the kinds that read nothing a telemetry
 * budget refuses keep nothing of it.
 */
describe("what a budget refused of the traces", () => {
  afterEach(() => {
    RefusedTelemetryReader.clearCache();
  });

  const tracesSignal: (
    data: Partial<TelemetryIngestionBudgetSignalStatus>,
  ) => TelemetryIngestionBudgetSignalStatus = (
    data: Partial<TelemetryIngestionBudgetSignalStatus>,
  ): TelemetryIngestionBudgetSignalStatus => {
    return {
      signal: ProductType.Traces,
      dailyBudgetBytes: 5_000_000,
      dailyBudgetSource: null,
      rateLimitBytesPerSecond: null,
      rateLimitSource: null,
      usedBytes: 5_000_000,
      droppedBytes: 2_048,
      droppedRequests: 12,
      throttledRequests: 0,
      percentUsed: 100,
      state: TelemetryIngestionBudgetState.Exhausted,
      warningCrossedAt: null,
      exhaustedAt: "2026-10-27T11:40:00.000Z",
      ...data,
    };
  };

  const tracesUsedUp: TelemetryIngestionBudgetStatus = {
    dayStartsAt: "2026-10-27T00:00:00.000Z",
    resetsAt: "2026-10-28T00:00:00.000Z",
    resetTime: "00:00",
    timezone: "UTC",
    warningPercent: 80,
    countersAvailable: true,
    project: {
      scope: TelemetryIngestionBudgetScope.Project,
      signals: [tracesSignal({})],
    },
    ingestionKeys: [],
    // A team whose own traces budget is used up too.
    teamsAndLabels: [
      {
        scope: TelemetryIngestionBudgetScope.Team,
        teamId: "0192f1a0-0000-7000-8000-00000000t301",
        teamName: "Payments",
        signals: [
          tracesSignal({
            exhaustedAt: "2026-10-27T11:10:00.000Z",
            droppedBytes: 900,
            droppedRequests: 3,
          }),
        ],
      },
    ],
  };

  test("the traces' scan keeps when, whose and how much on its result", async () => {
    const harness: Harness = stand({});
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(TelemetryIngestionBudgetStatusReader, "getProjectStatus")
      .mockResolvedValue(tracesUsedUp);

    const result: SecurityTelemetryScanResult =
      await SecurityTelemetryScanner.scanSource(
        source(SecurityTelemetrySourceKind.Traces, "2026-10-27T11:55:00.000Z"),
      );

    expect(result.refusedTelemetry).toEqual([
      {
        signal: ProductType.Traces,
        kind: RefusedTelemetryKind.BudgetUsedUp,
        scope: TelemetryIngestionBudgetScope.Team,
        scopeId: "0192f1a0-0000-7000-8000-00000000t301",
        scopeName: "Payments",
        from: "2026-10-27T11:10:00.000Z",
        to: null,
        refusedBytes: 900,
        refusedRequests: 3,
      },
      {
        signal: ProductType.Traces,
        kind: RefusedTelemetryKind.BudgetUsedUp,
        scope: TelemetryIngestionBudgetScope.Project,
        scopeId: PROJECT_ID.toString(),
        scopeName: "",
        from: "2026-10-27T11:40:00.000Z",
        to: null,
        refusedBytes: 2_048,
        refusedRequests: 12,
      },
    ]);

    expect(
      readRefusedTelemetryRecord(
        harness.updates[0]!["lastScanResult"] as JSONObject,
      ).refusals,
    ).toEqual(result.refusedTelemetry);
  });

  test.each([
    SecurityTelemetrySourceKind.NetworkFlows,
    SecurityTelemetrySourceKind.AuditLog,
    SecurityTelemetrySourceKind.RumSessions,
  ])(
    "%s reads nothing a telemetry budget refuses, and keeps nothing of it",
    async (kind: SecurityTelemetrySourceKind) => {
      const harness: Harness = stand({});
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      const read: ReturnType<typeof jest.spyOn> = jest
        .spyOn(TelemetryIngestionBudgetStatusReader, "getProjectStatus")
        .mockResolvedValue(tracesUsedUp);

      const result: SecurityTelemetryScanResult =
        await SecurityTelemetryScanner.scanSource(
          source(kind, "2026-10-27T11:50:00.000Z"),
        );

      expect(read).not.toHaveBeenCalled();
      expect(result.refusedTelemetry).toBeUndefined();
      expect(
        Object.keys(harness.updates[0]!["lastScanResult"] as JSONObject),
      ).not.toContain("refusedTelemetry");
    },
  );
});

/*
 * Where a copy of a scan's event stored before can be by its time, beyond
 * the event's own (#12238): what the duplicate check reads for it.
 */
describe("getTelemetryStoredTimeRange", () => {
  const window: TelemetryScanWindow = {
    projectId: PROJECT_ID,
    arrivedAfter: new Date("2026-10-27T11:50:00.000Z"),
    arrivedUntil: new Date("2026-10-27T11:55:00.000Z"),
    happenedAfter: new Date("2026-10-27T10:50:00.000Z"),
  };

  test("a flow's finding and a mass delete: the window they were read from, whose name their id carries", () => {
    for (const kind of [
      SecurityTelemetrySourceKind.NetworkFlows,
      SecurityTelemetrySourceKind.AuditLog,
    ]) {
      expect(
        getTelemetryStoredTimeRange({
          kind,
          event: event("a"),
          window,
          now: NOW,
        }),
      ).toEqual({
        startTime: window.happenedAfter,
        endTime: window.arrivedUntil,
      });
    }
  });

  test("a user seen in two countries is one event a UTC day: any time of that day so far", () => {
    const seen: NormalizedSecurityEvent = {
      ...event("rum"),
      time: new Date("2026-10-27T03:15:00.000Z"),
    };

    expect(
      getTelemetryStoredTimeRange({
        kind: SecurityTelemetrySourceKind.RumSessions,
        event: seen,
        window,
        now: NOW,
      }),
    ).toEqual({
      startTime: new Date("2026-10-27T00:00:00.000Z"),
      endTime: NOW,
    });

    // A day that is over: to its end.
    expect(
      getTelemetryStoredTimeRange({
        kind: SecurityTelemetrySourceKind.RumSessions,
        event: { ...seen, time: new Date("2026-10-26T22:00:00.000Z") },
        window,
        now: NOW,
      }),
    ).toEqual({
      startTime: new Date("2026-10-26T00:00:00.000Z"),
      endTime: new Date("2026-10-26T23:59:59.999Z"),
    });
  });

  test("a span's event has its span's time: nothing more is read", () => {
    expect(
      getTelemetryStoredTimeRange({
        kind: SecurityTelemetrySourceKind.Traces,
        event: event("a"),
        window,
        now: NOW,
      }),
    ).toBeUndefined();
  });
});
