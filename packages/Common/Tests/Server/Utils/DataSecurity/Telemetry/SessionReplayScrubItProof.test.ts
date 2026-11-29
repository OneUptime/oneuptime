import DataStoreFinding from "../../../../../Models/DatabaseModels/DataStoreFinding";
import DataStoreFindingService from "../../../../../Server/Services/DataStoreFindingService";
import { ContentScanOptions } from "../../../../../Server/Utils/DataSecurity/DataSecurityScanTypes";
import {
  EVERY_SERVICE_SCRUB_SCOPE,
  readScrubbableTarget,
} from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubCoverage";
import {
  planProvenScrubItRule,
  ProvenScrubItRule,
} from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubIt";
import { ScrubRuleSource } from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubPlanner";
import { ScrubProofRowReader } from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubProof";
import { TelemetrySampleSource } from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetrySampleSource";
import logger from "../../../../../Server/Utils/Logger";
import DataCategory from "../../../../../Types/DataSecurity/DataCategory";
import { DataStoreKind } from "../../../../../Types/DataSecurity/DataStoreKind";
import { ScrubTarget } from "../../../../../Types/DataSecurity/TelemetryScrubTarget";
import { JSONObject } from "../../../../../Types/JSON";
import LogScrubPatternType from "../../../../../Types/Log/LogScrubPatternType";
import ObjectID from "../../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * SCRUB IT'S RULE FOR A RUM SESSION REPLAY FINDING, PROVEN ON THE RECORDS
 * IT WAS SEEN IN (#11534).
 *
 * Scrub It proved the rule it plans on the records a finding was seen in
 * for logs, traces, AI calls and exceptions, and never for a session
 * replay's: a session replay store is a RUM application's, not a
 * service's, and the proof read the records under the rule's service -
 * which, for a replay's rule, is none. So a replay's rule was always made
 * as planned, and OneUptime AI never hid one on its own.
 *
 * Here Scrub It's own planner, with the finding read as it is stored and
 * the records stood in for by what the occurrences read returns: a
 * session's tag, a browser log's and a browser span's attribute are each
 * proven on the records the finding was seen in, read under the
 * application the store's key names - the rule still every service's and
 * app's, the narrowest a rule can be for a session.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000000b1534",
);
const WEB_APP: string = "0192f1a0-0000-7000-8000-0000000b1535";
const FINDING_ID: string = "0192f1a0-0000-7000-8000-0000000b1536";
const STORE_KEY: string = `telemetry:${WEB_APP}:${DataStoreKind.TelemetrySessionReplays}`;
const NOW: Date = new Date("2026-11-29T10:00:00.000Z");
const TOKEN: string = ["ghp", "_R8sK2mQ9vX4tL7wN1pZ6cB3yH5jD0fG2aE8u"].join(
  "",
);

const OPTIONS: ContentScanOptions = {
  limits: {
    maxObjects: 2000,
    maxBytesPerObject: 65536,
    maxBytesTotal: 52428800,
    maxRowsPerTable: 1000,
    maxTables: 200,
    deadline: new Date("2026-11-29T11:00:00.000Z"),
  },
  customDetectors: [],
  extraHints: [],
  disabledDataTypeIds: new Set<string>(),
  allowedValues: new Set<string>(),
  exclusions: [],
  fingerprintKey: "session-replay-scrub-it",
};

// The sessions the finding was seen in, as its last scan kept them.
const SEEN_IN: Array<{ time: string; sessionId: string }> = [
  { time: "2026-11-29T09:30:00.000Z", sessionId: "s-tagged-1" },
  { time: "2026-11-29T09:30:01.000Z", sessionId: "s-tagged-2" },
];

// Each read: whose records, and what it asked for - never a value.
interface Read {
  source: string;
  params: string;
}

let reads: Array<Read>;

function readerOf(
  kept: Array<JSONObject>,
  newest: Array<JSONObject> = [],
): ScrubProofRowReader {
  return async (data: Parameters<ScrubProofRowReader>[0]) => {
    reads.push({
      source: data.source.source,
      params: JSON.stringify(data.statement.query_params),
    });

    // Every candidate reads the same records: kept first, then the newest.
    return reads.length % 2 === 1 ? kept : newest;
  };
}

function storedFinding(data: {
  dataTypeId: string;
  location: string;
  dataCategory: DataCategory;
}): DataStoreFinding {
  return {
    id: new ObjectID(FINDING_ID),
    dataTypeId: data.dataTypeId,
    dataCategory: data.dataCategory,
    location: data.location,
    sampleRecords: SEEN_IN,
    lastSeenAt: new Date("2026-11-29T09:40:00.000Z"),
    isFoundByModel: false,
  } as unknown as DataStoreFinding;
}

function sessionRow(sessionId: string, at: number, token: string): JSONObject {
  return {
    ownerId: WEB_APP,
    recordTime: at,
    readSessionId: sessionId,
    readTags: [["github", token]],
  };
}

async function planFor(data: {
  dataTypeId: string;
  location: string;
  storeKey?: string | null | undefined;
  readRows: ScrubProofRowReader;
}): Promise<ProvenScrubItRule> {
  const scrubbable: { location: string; target: ScrubTarget } =
    readScrubbableTarget({
      kind: DataStoreKind.TelemetrySessionReplays,
      dataTypeId: data.dataTypeId,
      location: data.location,
    });

  return await planProvenScrubItRule({
    projectId: PROJECT_ID,
    kind: DataStoreKind.TelemetrySessionReplays,
    dataTypeId: data.dataTypeId,
    location: scrubbable.location,
    target: scrubbable.target as ScrubTarget & { signal: "log" | "trace" },
    // A session replay store has no service: it is a RUM application's.
    serviceId: null,
    storeKey: data.storeKey === undefined ? STORE_KEY : data.storeKey,
    findingId: FINDING_ID,
    options: OPTIONS,
    readRows: data.readRows,
    now: NOW,
  });
}

beforeEach(() => {
  reads = [];
  jest.spyOn(logger, "warn").mockImplementation((): void => {});
  jest.spyOn(logger, "debug").mockImplementation((): void => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Scrub It's rule for a session replay finding, proven on the records it was seen in", () => {
  test("a secret in a session's tag: proven on the sessions it was seen in and the application's newest, read under the application its store is of", async () => {
    jest.spyOn(DataStoreFindingService, "findOneBy").mockResolvedValue(
      storedFinding({
        dataTypeId: "github-token",
        location: "sessions.tags.github",
        dataCategory: DataCategory.SecretsAndCredentials,
      }) as never,
    );

    const planned: ProvenScrubItRule = await planFor({
      dataTypeId: "github-token",
      location: "sessions.tags.github",
      readRows: readerOf(
        [
          sessionRow("s-tagged-1", 1795900000000, TOKEN),
          sessionRow("s-tagged-2", 1795900001000, TOKEN),
        ],
        [sessionRow("s-tagged-3", 1795900002000, TOKEN)],
      ),
    });

    // Proven: it hid the token in every session that held it.
    expect(planned.proof).not.toBeNull();
    expect(planned.proof).toEqual(
      expect.objectContaining({
        findingRecordsRead: 2,
        recordsRead: 3,
        valuesWithData: 3,
        valuesStillWithData: 0,
        places: [
          {
            dataTypeId: "github-token",
            location: "sessions.tags.github",
            kind: DataStoreKind.TelemetrySessionReplays,
            findingId: FINDING_ID,
          },
        ],
      }),
    );
    expect(planned.signal).toBe("log");
    // The rule is every service's and app's: no rule can be one application's.
    expect(planned.scope).toEqual(EVERY_SERVICE_SCRUB_SCOPE);
    expect(planned.findingId).toBe(FINDING_ID);

    // Each read was of the application's sessions, under the application.
    expect(reads.length).toBeGreaterThanOrEqual(2);

    for (const read of reads) {
      expect(read.source).toBe(TelemetrySampleSource.RumSessions);
      expect(read.params).toContain(WEB_APP);
      expect(read.params).not.toContain(TOKEN);
    }
  });

  test("a store key that names no application leaves nothing to read the sessions under: the narrowest rule, unproven, as before - a secret's tag hidden whole", async () => {
    jest.spyOn(DataStoreFindingService, "findOneBy").mockResolvedValue(
      storedFinding({
        dataTypeId: "github-token",
        location: "sessions.tags.github",
        dataCategory: DataCategory.SecretsAndCredentials,
      }) as never,
    );

    const planned: ProvenScrubItRule = await planFor({
      dataTypeId: "github-token",
      location: "sessions.tags.github",
      storeKey: `telemetry:not-an-application:${DataStoreKind.TelemetrySessionReplays}`,
      readRows: readerOf([sessionRow("s-tagged-1", 1795900000000, TOKEN)]),
    });

    expect(reads).toEqual([]);
    expect(planned.proof).toBeNull();
    expect(planned.source).toBe(ScrubRuleSource.NamedKeys);
    expect(planned.plan.patternType).toBe(LogScrubPatternType.NamedKeys);
    expect(planned.plan.attributeKeys).toEqual(["github"]);
    expect(planned.scope).toEqual(EVERY_SERVICE_SCRUB_SCOPE);
  });

  test("a token in a browser span's attribute: a trace rule proven on the application's spans", async () => {
    jest.spyOn(DataStoreFindingService, "findOneBy").mockResolvedValue(
      storedFinding({
        dataTypeId: "github-token",
        location: "spans.attributes.auth.token",
        dataCategory: DataCategory.SecretsAndCredentials,
      }) as never,
    );

    const planned: ProvenScrubItRule = await planFor({
      dataTypeId: "github-token",
      location: "spans.attributes.auth.token",
      readRows: readerOf([
        {
          ownerId: WEB_APP,
          recordTime: 1795900000000,
          readTraceId: "t-1",
          readSpanId: "sp-1",
          readSessionId: "s-tagged-1",
          readAttributes: [["auth.token", TOKEN]],
        },
      ]),
    });

    expect(planned.signal).toBe("trace");
    expect(planned.proof).toEqual(
      expect.objectContaining({ valuesWithData: 1, valuesStillWithData: 0 }),
    );

    for (const read of reads) {
      expect(read.source).toBe(TelemetrySampleSource.RumSpans);
      expect(read.params).toContain(WEB_APP);
    }
  });

  test("an email in a browser log's attribute: a log rule proven on the application's logs, the attribute's other values kept", async () => {
    jest.spyOn(DataStoreFindingService, "findOneBy").mockResolvedValue(
      storedFinding({
        dataTypeId: "email-address",
        location: "logs.attributes.user.email",
        dataCategory: DataCategory.ContactAndIdentity,
      }) as never,
    );

    const planned: ProvenScrubItRule = await planFor({
      dataTypeId: "email-address",
      location: "logs.attributes.user.email",
      readRows: readerOf(
        [
          {
            ownerId: WEB_APP,
            recordTime: 1795900000000,
            readLogId: ObjectID.generate().toString(),
            readSessionId: "s-tagged-1",
            readAttributes: [["user.email", "noor.haddad@acmecorp.io"]],
          },
        ],
        [
          {
            ownerId: WEB_APP,
            recordTime: 1795900005000,
            readLogId: ObjectID.generate().toString(),
            readSessionId: "s-other-1",
            readAttributes: [["user.email", "not signed in"]],
          },
        ],
      ),
    });

    expect(planned.signal).toBe("log");
    expect(planned.proof).toEqual(
      expect.objectContaining({
        valuesWithData: 1,
        valuesStillWithData: 0,
        otherValues: 1,
        otherValuesChanged: 0,
      }),
    );

    for (const read of reads) {
      expect(read.source).toBe(TelemetrySampleSource.RumLogs);
      expect(read.params).toContain(WEB_APP);
    }
  });
});
