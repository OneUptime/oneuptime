import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import RumSession from "Common/Models/AnalyticsModels/RumSession";
import Span from "Common/Models/AnalyticsModels/Span";
import DataSecurityAiProposal from "Common/Models/DatabaseModels/DataSecurityAiProposal";
import DataSecurityIssue from "Common/Models/DatabaseModels/DataSecurityIssue";
import DataStore from "Common/Models/DatabaseModels/DataStore";
import DataStoreFinding from "Common/Models/DatabaseModels/DataStoreFinding";
import LogScrubRule from "Common/Models/DatabaseModels/LogScrubRule";
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import TraceScrubRule from "Common/Models/DatabaseModels/TraceScrubRule";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService, {
  Results,
} from "Common/Server/Services/AnalyticsDatabaseService";
import DataSecurityAiProposalService from "Common/Server/Services/DataSecurityAiProposalService";
import DataStoreFindingService from "Common/Server/Services/DataStoreFindingService";
import DataStoreService from "Common/Server/Services/DataStoreService";
import LogScrubRuleDatabaseService from "Common/Server/Services/LogScrubRuleService";
import RumApplicationService from "Common/Server/Services/RumApplicationService";
import ServiceService from "Common/Server/Services/ServiceService";
import TraceScrubRuleDatabaseService from "Common/Server/Services/TraceScrubRuleService";
import ScrubTelemetryAction, {
  readScrubPlan,
  ScrubLane,
  ScrubPlan,
} from "Common/Server/Utils/AI/DataSecurity/Actions/ScrubTelemetryAction";
import { ScrubPlanRule } from "Common/Server/Utils/AI/DataSecurity/Actions/ScrubTelemetryPlan";
import {
  DataSecurityAiPlanOutcome,
  DataSecurityAiPlannedChange,
} from "Common/Server/Utils/AI/DataSecurity/DataSecurityAiAction";
import { getClickhouseDatabaseName } from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import * as IssueFindings from "Common/Server/Utils/DataSecurity/DataSecurityIssueFindings";
import * as Jobs from "Common/Server/Utils/DataSecurity/DataSecurityJobs";
import DataSecurityRunner from "Common/Server/Utils/DataSecurity/DataSecurityRunner";
import {
  ContentScanOptions,
  LocationFindings,
} from "Common/Server/Utils/DataSecurity/DataSecurityScanTypes";
import {
  scanProjectTelemetry,
  TelemetryStoreScan,
} from "Common/Server/Utils/DataSecurity/Telemetry/TelemetryDataScanner";
import * as ScrubCoverage from "Common/Server/Utils/DataSecurity/Telemetry/TelemetryScrubCoverage";
import * as ScrubImpact from "Common/Server/Utils/DataSecurity/Telemetry/TelemetryScrubImpact";
import LlmConversationPrivacy from "Common/Server/Utils/LlmObservability/LlmConversationPrivacy";
import {
  compileScrubRule,
  CompiledScrubRule as EngineCompiledScrubRule,
  ScrubEngineRule,
} from "Common/Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule";
import {
  DATA_SECURITY_AI_PROPOSAL_KINDS,
  DataSecurityAiAskReason,
  DataSecurityAiProposalKind,
  DataSecurityAiWithoutAskingVerdict,
  DataSecurityAiWork,
  getDataSecurityAiWithoutAskingVerdict,
  getDefaultDataSecurityAiWork,
} from "Common/Types/DataSecurity/DataSecurityAi";
import { getBuiltInDataType } from "Common/Types/DataSecurity/DataTypeCatalog";
import DataTypeNamer from "Common/Types/DataSecurity/DataTypeNamer";
import { DataStoreKind } from "Common/Types/DataSecurity/DataStoreKind";
import { FindingSampleRecord } from "Common/Types/DataSecurity/FindingSampleRecord";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  TELEMETRY_FIELD_READER_KINDS,
  TelemetryFieldReaders,
  TelemetryFieldReadersByKind,
} from "Common/Types/Telemetry/TelemetryFieldReaders";
import LogScrubRuleService from "../../FeatureSet/Telemetry/Services/LogScrubRuleService";
import SessionReplayScrubService from "../../FeatureSet/Telemetry/Services/SessionReplayScrubService";
import TraceScrubRuleService from "../../FeatureSet/Telemetry/Services/TraceScrubRuleService";

/*
 * ------------------------------------------------------------------
 * A SESSION REPLAY FINDING'S RULE, PROVEN ON THE RECORDED SESSIONS AND
 * CONTAINED BY ONEUPTIME AI ON ITS OWN, IN A REAL CLICKHOUSE (#11534).
 *
 * Scrub It proved the rule it plans on the records a finding was seen in
 * for a service's logs, traces, AI calls and exceptions - never for a RUM
 * application's session replays, whose records it read under the rule's
 * service, which for a replay's rule is none. So a secret a page tagged its
 * sessions with, or its browser logged, was only ever proposed.
 *
 * Here, on the product's own RumSessionV1, Log and Span columns, a RUM
 * application recorded sessions whose tags hold a GitHub token, a password
 * and an email, and browser logs and spans that carry a token:
 *
 *   - the scan finds each, and OneUptime AI plans the containment as it
 *     does each hour: every secret's rule proven on the very sessions, logs
 *     and spans it was seen in, read under the application, changing none
 *     of the other values there - so, with nothing reading what it hides,
 *     it runs on its own under the project's defaults. The email's rule is
 *     proven too, and waits for a person: it is personal data;
 *   - no statement the proof sent, nor anything ClickHouse logged of them,
 *     holds a planted value;
 *   - made as OneUptime, the rules - every service's and app's, the
 *     narrowest a rule can be for a session - run through ingest's own code
 *     over the next sessions' tags, browser logs and spans leave no secret
 *     the scan finds there again, while the email, still waiting, is.
 *
 * Opt in against a disposable local server, credentials in the URL:
 *
 *   docker run -d --rm -p 18534:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18534 \
 *     npx jest Tests/Telemetry/SessionReplayScrubProofClickhouse.test.ts
 *
 * The suite creates and drops only its own uniquely named database. The
 * App Test workflow provides the server, and the guard at the bottom fails
 * the run there if it ever goes missing.
 * ------------------------------------------------------------------
 */

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `session_replay_proof_${process.pid}_${Date.now()}`;

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000000b1534",
);
const WEB_APP: string = "0192f1a0-0000-7000-8000-0000000b1535";
const STORE_ID: ObjectID = new ObjectID("0192f1a0-0000-7000-8000-0000000b1536");
const ISSUE_ID: ObjectID = new ObjectID("0192f1a0-0000-7000-8000-0000000b1537");
const STORE_KEY: string = `telemetry:${WEB_APP}:${DataStoreKind.TelemetrySessionReplays}`;

// What the page tagged its sessions with, and what its browser sent.
const PLANTED: Readonly<Record<string, string>> = {
  githubToken: ["ghp", "_R8sK2mQ9vX4tL7wN1pZ6cB3yH5jD0fG2aE8u"].join(""),
  password: "vH7#qL2!xT9$mR4@",
  email: "noor.haddad@acmecorp.io",
  logToken: ["ghp", "_T4nB8vQ2mK7xR1wL9pZ3cY6hJ5dF0gA2eS8u"].join(""),
  spanToken: ["ghp", "_W7kP3zN9qL2vR8mX1tB6cH4yJ5dG0fA2eQ8s"].join(""),
};

const TAGS: Readonly<Record<string, string>> = {
  github: PLANTED["githubToken"]!,
  password: PLANTED["password"]!,
  customer: PLANTED["email"]!,
  build: "2026.11.29",
  experiment: "checkout-b",
};

const TAGGED_SESSIONS: ReadonlyArray<string> = ["s-tagged-1", "s-tagged-2"];

// The secrets' places, and the data type each is found as.
const SECRET_PLACES: ReadonlyArray<{ location: string; dataTypeId: string }> =
  [
    { location: "sessions.tags.github", dataTypeId: "github-token" },
    { location: "sessions.tags.password", dataTypeId: "generic-secret" },
    { location: "logs.attributes.auth.token", dataTypeId: "github-token" },
    { location: "spans.attributes.auth.token", dataTypeId: "github-token" },
  ];
const EMAIL_PLACE: { location: string; dataTypeId: string } = {
  location: "sessions.tags.customer",
  dataTypeId: "email-address",
};

let client: ClickhouseClient;
let clickhouse: ClickhouseDatabase;
// Every statement the scan and the proof sent.
const sent: Array<Statement> = [];

function inDatabase(query: string): string {
  return query.split(`${getClickhouseDatabaseName()}.`).join(`${database}.`);
}

function options(): ContentScanOptions {
  return {
    limits: {
      maxObjects: 2000,
      maxBytesPerObject: 65536,
      maxBytesTotal: 52428800,
      maxRowsPerTable: 1000,
      maxTables: 200,
      deadline: new Date(Date.now() + 60 * 60 * 1000),
    },
    customDetectors: [],
    extraHints: [],
    disabledDataTypeIds: new Set(),
    allowedValues: new Set(),
    exclusions: [],
    fingerprintKey: "test-key",
  };
}

const retentionDate: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 15),
);

// A ClickHouse DateTime64 the JSON insert reads.
function at(time: Date): string {
  return time.toISOString().replace("T", " ").replace("Z", "");
}

function sessionRow(data: {
  sessionId: string;
  startTime: Date;
  tags: Record<string, string>;
}): JSONObject {
  return {
    projectId: PROJECT_ID.toString(),
    rumApplicationId: WEB_APP,
    primaryEntityId: WEB_APP,
    primaryEntityType: "RealUserMonitor",
    startTime: at(data.startTime),
    endTime: at(new Date(data.startTime.getTime() + 60_000)),
    sessionId: data.sessionId,
    version: String(data.startTime.getTime()),
    entryUrl: "https://shop.example.com/checkout",
    appVersion: "2026.11.29",
    tags: data.tags,
    attributes: { "recorder.capabilities": "clicks,network" },
    identifiedUserTraits: {},
    identifiedUserLabel: "",
    retentionDate: retentionDate,
  };
}

// A browser log line of the application's, in a session.
function browserLogRow(data: {
  sessionId: string;
  time: Date;
  attributes: Record<string, string>;
}): JSONObject {
  return {
    _id: ObjectID.generate().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(data.time),
    projectId: PROJECT_ID.toString(),
    primaryEntityId: WEB_APP,
    primaryEntityType: "RealUserMonitor",
    time: OneUptimeDate.toClickhouseDateTime64(data.time),
    timeUnixNano: String(data.time.getTime() * 1000000),
    severityText: "Information",
    severityNumber: 9,
    attributes: data.attributes,
    attributeKeys: Object.keys(data.attributes).sort(),
    entityKeys: [],
    traceId: "",
    spanId: "",
    sessionId: data.sessionId,
    body: "Checkout started",
    retentionDate,
  };
}

// A browser span of the application's, in a session.
function browserSpanRow(data: {
  sessionId: string;
  spanId: string;
  time: Date;
  attributes: Record<string, string>;
}): JSONObject {
  const startNs: string = String(BigInt(data.time.getTime()) * BigInt(1000000));

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(data.time),
    projectId: PROJECT_ID.toString(),
    primaryEntityId: WEB_APP,
    primaryEntityType: "RealUserMonitor",
    startTime: OneUptimeDate.toClickhouseDateTime64(data.time),
    endTime: OneUptimeDate.toClickhouseDateTime64(data.time),
    startTimeUnixNano: startNs,
    endTimeUnixNano: String(BigInt(startNs) + BigInt(12000000)),
    durationUnixNano: "12000000",
    traceId: `trace-${data.spanId}`,
    spanId: data.spanId,
    parentSpanId: "",
    sessionId: data.sessionId,
    attributes: data.attributes,
    attributeKeys: Object.keys(data.attributes).sort(),
    entityKeys: [],
    statusCode: 0,
    name: "POST /api/checkout",
    kind: "SPAN_KIND_CLIENT",
    isRootSpan: true,
    retentionDate,
  };
}

async function insert(
  model: AnalyticsBaseModel,
  rows: Array<JSONObject>,
): Promise<void> {
  await client.insert({
    table: `${database}.${model.tableName}`,
    format: "JSONEachRow",
    values: rows,
  });
}

async function scanSince(since: Date): Promise<TelemetryStoreScan> {
  const scans: Array<TelemetryStoreScan> = await scanProjectTelemetry({
    projectId: PROJECT_ID,
    sampleSize: 500,
    since,
    options: options(),
  });

  return scans.find((scan: TelemetryStoreScan): boolean => {
    return (
      scan.kind === DataStoreKind.TelemetrySessionReplays &&
      scan.serviceId === WEB_APP
    );
  })!;
}

function locationOf(
  scan: TelemetryStoreScan,
  location: string,
): LocationFindings | undefined {
  return scan.result.locations.find((entry: LocationFindings): boolean => {
    return entry.location === location;
  });
}

function typesAt(scan: TelemetryStoreScan, location: string): Array<string> {
  return (locationOf(scan, location)?.classifications || []).map(
    (classification: { dataTypeId: string }): string => {
      return classification.dataTypeId;
    },
  );
}

// The scan's findings at the places, as the store keeps them.
function findingsOf(
  scan: TelemetryStoreScan,
  places: ReadonlyArray<{ location: string; dataTypeId: string }>,
): Array<DataStoreFinding> {
  return places.map(
    (place: { location: string; dataTypeId: string }): DataStoreFinding => {
      const found: LocationFindings = locationOf(scan, place.location)!;
      const classification: { dataTypeId: string; valuesWithMatch: number } =
        found.classifications.find((each: { dataTypeId: string }): boolean => {
          return each.dataTypeId === place.dataTypeId;
        })!;
      const finding: DataStoreFinding = new DataStoreFinding(
        ObjectID.generate(),
      );

      finding.projectId = PROJECT_ID;
      finding.dataStoreId = STORE_ID;
      finding.dataTypeId = place.dataTypeId;
      finding.dataCategory = getBuiltInDataType(place.dataTypeId)!.category;
      finding.location = place.location;
      finding.matchCount = classification.valuesWithMatch;
      finding.lastSeenAt = new Date();
      finding.isFoundByModel = false;
      finding.sampleRecords = (found.sampleRecords?.[place.dataTypeId] ||
        []) as unknown as DataStoreFinding["sampleRecords"];

      return finding;
    },
  );
}

// Nothing in the project reads what the rules hide: every kind looked at, none found.
function nothingReads(): TelemetryFieldReaders {
  const kinds: Partial<TelemetryFieldReadersByKind> = {};

  for (const kind of TELEMETRY_FIELD_READER_KINDS) {
    kinds[kind] = { readers: [], hiddenCount: 0, isChecked: true };
  }

  return {
    kinds: kinds as TelemetryFieldReadersByKind,
    securityEvents: { isChecked: true, sources: [], loses: [] },
  };
}

// How the project's defaults judge a change: OneUptime AI's Contain work, out of the box.
function verdictOf(
  change: DataSecurityAiPlannedChange,
): DataSecurityAiWithoutAskingVerdict {
  return getDataSecurityAiWithoutAskingVerdict({
    work: getDefaultDataSecurityAiWork({ severity: "Critical" })[
      DataSecurityAiWork.Contain
    ],
    safety:
      DATA_SECURITY_AI_PROPOSAL_KINDS[DataSecurityAiProposalKind.ScrubTelemetry]
        .safety,
    meetsDefaultConditions: change.meetsDefaultConditions,
    canRunWithoutAsking: change.canRunWithoutAsking !== false,
    isNamedByRule: false,
    requireTwoApprovalsForRiskierChanges: false,
    changesWithoutAskingThisHour: 0,
  });
}

function placesOf(change: DataSecurityAiPlannedChange): Array<string> {
  return readScrubPlan(change.plan)!
    .places.map((place: { location: string; dataTypeId: string }): string => {
      return `${place.dataTypeId}@${place.location}`;
    })
    .sort();
}

integration(
  "a session replay finding's rule, proven on the recorded sessions and contained by OneUptime AI, in a real ClickHouse (#11534)",
  () => {
    // The recorded sessions, logs and spans: half an hour ago.
    const recordedAt: Date = new Date(Date.now() - 30 * 60 * 1000);
    let findings: Array<DataStoreFinding> = [];
    // The scrub rules made, as the database would keep them.
    const madeLogRules: Array<LogScrubRule> = [];
    const madeTraceRules: Array<TraceScrubRule> = [];
    const proofs: Map<string, JSONObject> = new Map();
    const marks: Array<{ id: string; isScrubbed: unknown }> = [];
    let planned: DataSecurityAiPlanOutcome | null = null;

    beforeAll(async (): Promise<void> => {
      // The real ClickHouse HTTP client needs Node timers with unref().
      jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
      jest
        .spyOn(globalThis, "clearTimeout")
        .mockImplementation(nodeClearTimeout);

      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      const config: ClickHouseClientConfigOptions = {
        url: `${url.protocol}//${url.host}`,
        username: decodeURIComponent(url.username) || "default",
        password: decodeURIComponent(url.password),
        database: database,
        request_timeout: 120000,
      };

      clickhouse = new ClickhouseDatabase(config);
      // connect() creates the database before opening the pool on it.
      client = await clickhouse.connect(config);

      // The product's own columns, codecs and skip indexes, under a plain MergeTree.
      for (const modelType of [RumSession, Log, Span] as Array<{
        new (): AnalyticsBaseModel;
      }>) {
        const model: AnalyticsBaseModel = new modelType();
        const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
          modelType,
          database: clickhouse,
        }).toColumnsCreateStatement(model.tableColumns);

        await client.command({
          query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
          query_params: columns.query_params,
        });
      }

      await insert(new RumSession(), [
        ...TAGGED_SESSIONS.map(
          (sessionId: string, index: number): JSONObject => {
            return sessionRow({
              sessionId,
              startTime: new Date(recordedAt.getTime() + index * 1000),
              tags: { ...TAGS },
            });
          },
        ),
        // A guest's session: the customer tag holds no email.
        sessionRow({
          sessionId: "s-guest-1",
          startTime: new Date(recordedAt.getTime() + 5000),
          tags: {
            customer: "guest",
            build: TAGS["build"]!,
            experiment: TAGS["experiment"]!,
          },
        }),
      ]);
      await insert(new Log(), [
        browserLogRow({
          sessionId: "s-tagged-1",
          time: new Date(recordedAt.getTime() + 2000),
          attributes: { "auth.token": PLANTED["logToken"]!, page: "/cart" },
        }),
        browserLogRow({
          sessionId: "s-tagged-2",
          time: new Date(recordedAt.getTime() + 3000),
          attributes: { "auth.token": PLANTED["logToken"]!, page: "/pay" },
        }),
      ]);
      await insert(new Span(), [
        browserSpanRow({
          sessionId: "s-tagged-1",
          spanId: "sp-tagged-1",
          time: new Date(recordedAt.getTime() + 2500),
          attributes: {
            "auth.token": PLANTED["spanToken"]!,
            "http.method": "POST",
          },
        }),
      ]);

      // Every read the scan and the proof make, against this database.
      jest
        .spyOn(AnalyticsDatabaseService.prototype, "executeQuery")
        .mockImplementation((async (statement: Statement): Promise<Results> => {
          sent.push(statement);

          const result: { json: () => Promise<unknown> } = await client.query({
            query: inDatabase(statement.query),
            query_params: statement.query_params,
            format: "JSON",
          });
          const data: Array<JSONObject> = (
            (await result.json()) as { data: Array<JSONObject> }
          ).data;

          return {
            json: (): Promise<unknown> => {
              return Promise.resolve({ data });
            },
          } as unknown as Results;
        }) as never);

      const application: RumApplication = new RumApplication();
      application._id = WEB_APP;
      application.name = "storefront-web";

      jest
        .spyOn(RumApplicationService, "findBy")
        .mockResolvedValue([application] as never);
      jest.spyOn(ServiceService, "findBy").mockResolvedValue([] as never);
      jest
        .spyOn(LlmConversationPrivacy, "getRestrictedServiceIds")
        .mockResolvedValue([]);

      // The findings, as the store keeps them: read by id, by the plan and the change.
      jest
        .spyOn(IssueFindings, "readCountedTelemetryFindings")
        .mockImplementation(async () => {
          return findings;
        });
      jest.spyOn(DataStoreFindingService, "findOneBy").mockImplementation((async (
        findBy: { query: { _id: unknown } },
      ) => {
        return (
          findings.find((finding: DataStoreFinding): boolean => {
            return finding.id!.toString() === String(findBy.query._id);
          }) || null
        );
      }) as never);
      jest
        .spyOn(DataStoreFindingService, "updateColumnsByIdWithoutHooks")
        .mockImplementation((async (data: {
          id: ObjectID;
          data: { isScrubbed: unknown };
        }) => {
          marks.push({
            id: data.id.toString(),
            isScrubbed: data.data.isScrubbed,
          });
        }) as never);
      jest.spyOn(DataStoreService, "findOneById").mockResolvedValue({
        id: STORE_ID,
        name: "storefront-web · TelemetrySessionReplays",
      } as never);

      // The project's scrub rules: those this change makes, as coverage reads them.
      jest
        .spyOn(ScrubCoverage, "getScrubCoverage")
        .mockImplementation(async () => {
          return {
            rules: [
              ...madeLogRules.map(
                (rule: LogScrubRule): ScrubCoverage.CoveringScrubRule => {
                  return {
                    id: rule._id!.toString(),
                    name: rule.name || "",
                    signal: "log",
                    patternType: rule.patternType || "",
                    customRegex: rule.customRegex || undefined,
                    fieldsToScrub: rule.fieldsToScrub || "",
                    attributeKeys: (rule.attributeKeys as Array<string>) || [],
                  };
                },
              ),
              ...madeTraceRules.map(
                (rule: TraceScrubRule): ScrubCoverage.CoveringScrubRule => {
                  return {
                    id: rule._id!.toString(),
                    name: rule.name || "",
                    signal: "trace",
                    patternType: rule.patternType || "",
                    customRegex: rule.customRegex || undefined,
                    fieldsToScrub: rule.fieldsToScrub || "",
                    attributeKeys: (rule.attributeKeys as Array<string>) || [],
                  };
                },
              ),
            ],
          };
        });
      jest
        .spyOn(LogScrubRuleDatabaseService, "create")
        .mockImplementation((async (data: { data: LogScrubRule }) => {
          data.data._id = ObjectID.generate().toString();
          madeLogRules.push(data.data);

          return data.data;
        }) as never);
      jest
        .spyOn(TraceScrubRuleDatabaseService, "create")
        .mockImplementation((async (data: { data: TraceScrubRule }) => {
          data.data._id = ObjectID.generate().toString();
          madeTraceRules.push(data.data);

          return data.data;
        }) as never);

      for (const service of [
        LogScrubRuleDatabaseService,
        TraceScrubRuleDatabaseService,
      ]) {
        jest.spyOn(service, "updateOneById").mockImplementation((async (data: {
          id: ObjectID;
          data: { proof: JSONObject };
        }) => {
          proofs.set(data.id.toString(), data.data.proof);
        }) as never);
      }

      // Nothing reads what they hide, and no person took a rule back here.
      jest
        .spyOn(ScrubImpact, "findScrubRuleReaders")
        .mockResolvedValue(nothingReads());
      jest
        .spyOn(DataSecurityAiProposalService, "findBy")
        .mockResolvedValue([] as never);
      jest
        .spyOn(DataSecurityRunner, "getScanSetup")
        .mockResolvedValue({ options: options() } as never);
      jest.spyOn(Jobs, "queueDataSecurityEvaluation").mockResolvedValue(undefined);
    });

    afterAll(async (): Promise<void> => {
      jest.restoreAllMocks();

      if (client) {
        try {
          await client.command({
            query: `DROP DATABASE IF EXISTS ${database}`,
          });
        } finally {
          await clickhouse.disconnect();
        }
      }
    });

    function context(): {
      projectId: ObjectID;
      issue: DataSecurityIssue;
      store: DataStore;
      dataTypeNamer: DataTypeNamer;
      now: Date;
    } {
      return {
        projectId: PROJECT_ID,
        issue: {
          id: ISSUE_ID,
          checkId: "secrets-in-telemetry",
          title: "Secrets in telemetry",
          dataStoreId: STORE_ID,
        } as unknown as DataSecurityIssue,
        store: {
          id: STORE_ID,
          name: "storefront-web · TelemetrySessionReplays",
          kind: DataStoreKind.TelemetrySessionReplays,
          storeKey: STORE_KEY,
        } as unknown as DataStore,
        dataTypeNamer: DataTypeNamer.withoutCustomTypes(),
        now: new Date(),
      };
    }

    function changeIn(lane: ScrubLane): DataSecurityAiPlannedChange {
      expect(planned!.kind).toBe("planned");

      return (
        planned as { changes: Array<DataSecurityAiPlannedChange> }
      ).changes.find((change: DataSecurityAiPlannedChange): boolean => {
        return readScrubPlan(change.plan)?.lane === lane;
      })!;
    }

    test("the scan finds the secrets and the email in the sessions' tags, the browser logs and the spans", async () => {
      const replays: TelemetryStoreScan = await scanSince(
        new Date(recordedAt.getTime() - 60_000),
      );

      for (const place of [...SECRET_PLACES, EMAIL_PLACE]) {
        expect({
          location: place.location,
          types: typesAt(replays, place.location),
        }).toEqual({
          location: place.location,
          types: expect.arrayContaining([place.dataTypeId]),
        });
      }

      findings = findingsOf(replays, [...SECRET_PLACES, EMAIL_PLACE]);

      // Each finding kept the records it was seen in: the tags', its two sessions.
      expect(
        (
          findings[0]!.sampleRecords as unknown as Array<FindingSampleRecord>
        ).map((record: FindingSampleRecord): string => {
          return record.sessionId || "";
        }),
      ).toEqual(expect.arrayContaining([...TAGGED_SESSIONS]));
    });

    test("OneUptime AI's plan: every secret's rule proven on the records it was seen in, under the application, and run on its own under the project's defaults - the email's proven, and waiting", async () => {
      expect(findings.length).toBe(SECRET_PLACES.length + 1);

      sent.length = 0;
      planned = await ScrubTelemetryAction.plan(context());

      const alone: DataSecurityAiPlannedChange = changeIn(ScrubLane.Alone);
      const widen: DataSecurityAiPlannedChange = changeIn(ScrubLane.Widen);

      expect(alone).toBeDefined();
      expect(placesOf(alone)).toEqual(
        SECRET_PLACES.map(
          (place: { location: string; dataTypeId: string }): string => {
            return `${place.dataTypeId}@${place.location}`;
          },
        ).sort(),
      );

      const plan: ScrubPlan = readScrubPlan(alone.plan)!;

      // For no one service: a session replay's rule is every service's and app's.
      expect(plan.serviceId).toBeUndefined();

      for (const rule of plan.rules!) {
        expect({ rule: rule.name, waits: rule.waitReasons }).toEqual({
          rule: rule.name,
          waits: [],
        });
        expect(rule.proof).toBeTruthy();
        expect(rule.proof!.valuesStillWithData).toBe(0);
        expect(rule.proof!.otherValuesChanged).toBe(0);
        expect(rule.proof!.findingRecordsRead).toBeGreaterThan(0);
      }

      // The tags' rule was proven on the two sessions the secrets were seen in.
      const tagsRule: ScrubPlanRule = plan.rules!.find(
        (rule: ScrubPlanRule): boolean => {
          return rule.proof!.places.some(
            (place: { location: string }): boolean => {
              return place.location === "sessions.tags.github";
            },
          );
        },
      )!;

      expect(tagsRule.proof!.findingRecordsRead).toBeGreaterThanOrEqual(2);

      // Made on its own, out of the box.
      expect(alone.meetsDefaultConditions).toBe(true);
      expect(alone.canRunWithoutAsking).toBe(true);
      expect(verdictOf(alone)).toEqual({
        runWithoutAsking: true,
        askReason: null,
      });
      expect(alone.proofMarkdown).toContain("the newest of its application");

      // The email: proven too, but personal data - a person decides.
      expect(placesOf(widen)).toEqual([
        `${EMAIL_PLACE.dataTypeId}@${EMAIL_PLACE.location}`,
      ]);
      expect(readScrubPlan(widen.plan)!.rules![0]!.proof).toBeTruthy();
      expect(readScrubPlan(widen.plan)!.rules![0]!.proof!.otherValues).toBe(1);
      expect(verdictOf(widen)).toEqual({
        runWithoutAsking: false,
        askReason: DataSecurityAiAskReason.NotProvenSafe,
      });

      // The proof read the application's records: sessions, browser logs and spans.
      const tables: Set<string> = new Set(
        sent.map((statement: Statement): string => {
          return statement.query;
        }),
      );

      expect(
        [...tables].some((query: string): boolean => {
          return query.includes(new RumSession().tableName);
        }),
      ).toBe(true);
      expect(
        [...tables].some((query: string): boolean => {
          return query.includes(new Log().tableName);
        }),
      ).toBe(true);
      expect(
        [...tables].some((query: string): boolean => {
          return query.includes(new Span().tableName);
        }),
      ).toBe(true);
    });

    test("no statement the proof sent, and nothing ClickHouse logged of them, holds a planted value", async () => {
      expect(sent.length).toBeGreaterThan(0);

      for (const statement of sent) {
        const text: string = JSON.stringify([
          statement.query,
          statement.query_params,
        ]);

        for (const value of Object.values(PLANTED)) {
          expect(text).not.toContain(value);
        }
      }

      await client.command({ query: "SYSTEM FLUSH LOGS" });

      const logged: Array<JSONObject> = (
        (await (
          await client.query({
            query: `SELECT query FROM system.query_log WHERE has(databases, '${database}') AND query NOT LIKE '%INSERT INTO%'`,
            format: "JSON",
          })
        ).json()) as { data: Array<JSONObject> }
      ).data;

      expect(logged.length).toBeGreaterThan(0);

      for (const row of logged) {
        for (const value of Object.values(PLANTED)) {
          expect(String(row["query"])).not.toContain(value);
        }
      }
    });

    test("made as OneUptime and run through ingest's own code over the next sessions, logs and spans, the rules leave no secret the scan finds again - the email, still waiting, is", async () => {
      const alone: DataSecurityAiPlannedChange = changeIn(ScrubLane.Alone);

      await ScrubTelemetryAction.apply({
        projectId: PROJECT_ID,
        proposal: {
          id: ObjectID.generate(),
          kind: DataSecurityAiProposalKind.ScrubTelemetry,
          dataStoreId: STORE_ID,
          dataSecurityIssueId: ISSUE_ID,
          title: alone.title,
          plan: alone.plan,
        } as unknown as DataSecurityAiProposal,
        // Without asking: as OneUptime, no person.
        actor: { props: { isRoot: true } },
      });

      // Each rule every service's and app's, kept with the proof it was made on.
      expect(madeLogRules.length + madeTraceRules.length).toBeGreaterThan(0);
      expect(madeTraceRules.length).toBeGreaterThan(0);

      for (const rule of [...madeLogRules, ...madeTraceRules]) {
        expect(rule.serviceId).toBeUndefined();
        expect(proofs.get(rule._id!.toString())).toBeTruthy();
      }

      // Every secret's place reads as scrubbed; the email's was not in this change.
      for (const finding of findings) {
        const mark: { id: string; isScrubbed: unknown } | undefined =
          marks.find((each: { id: string }): boolean => {
            return each.id === finding.id!.toString();
          });

        expect({ location: finding.location, mark: mark?.isScrubbed }).toEqual(
          {
            location: finding.location,
            mark: finding.location === EMAIL_PLACE.location ? undefined : true,
          },
        );
      }

      const logRules: Array<EngineCompiledScrubRule<ScrubEngineRule>> =
        madeLogRules
          .map((rule: LogScrubRule) => {
            return compileScrubRule(rule as unknown as ScrubEngineRule);
          })
          .filter(Boolean) as Array<EngineCompiledScrubRule<ScrubEngineRule>>;
      const traceRules: Array<EngineCompiledScrubRule<ScrubEngineRule>> =
        madeTraceRules
          .map((rule: TraceScrubRule) => {
            return compileScrubRule(rule as unknown as ScrubEngineRule);
          })
          .filter(Boolean) as Array<EngineCompiledScrubRule<ScrubEngineRule>>;

      // The next sessions, logs and spans the page sends the same way, through ingest's code.
      const ruleMadeAt: Date = new Date(Date.now() - 10 * 60 * 1000);
      const scrubbedTags: Record<string, string> =
        SessionReplayScrubService.scrubTags({
          tags: { ...TAGS },
          compiledRules: logRules as never,
          rumApplicationId: WEB_APP,
          appVersion: "2026.11.29",
          countValues: false,
        });

      // What the rules do not hide is as the page sent it.
      expect(scrubbedTags["build"]).toBe(TAGS["build"]);
      expect(scrubbedTags["experiment"]).toBe(TAGS["experiment"]);
      expect(scrubbedTags["customer"]).toBe(PLANTED["email"]);

      const nextLogs: Array<JSONObject> = ["s-after-1", "s-after-2"].map(
        (sessionId: string, index: number): JSONObject => {
          return LogScrubRuleService.scrubLog(
            browserLogRow({
              sessionId,
              time: new Date(ruleMadeAt.getTime() + 60_000 + index * 1000),
              attributes: {
                "auth.token": PLANTED["logToken"]!,
                page: "/cart",
              },
            }),
            logRules as never,
            null,
            { countValues: false },
          );
        },
      );
      const nextSpan: JSONObject = TraceScrubRuleService.scrubSpan(
        browserSpanRow({
          sessionId: "s-after-1",
          spanId: "sp-after-1",
          time: new Date(ruleMadeAt.getTime() + 61_500),
          attributes: {
            "auth.token": PLANTED["spanToken"]!,
            "http.method": "POST",
          },
        }),
        traceRules as never,
        null,
        { countValues: false },
      );

      await insert(
        new RumSession(),
        ["s-after-1", "s-after-2"].map(
          (sessionId: string, index: number): JSONObject => {
            return sessionRow({
              sessionId,
              startTime: new Date(ruleMadeAt.getTime() + 60_000 + index * 1000),
              tags: scrubbedTags,
            });
          },
        ),
      );
      await insert(new Log(), nextLogs);
      await insert(new Span(), [nextSpan]);

      // Stored: none of the secrets, in any table.
      for (const model of [new RumSession(), new Log(), new Span()]) {
        const stored: string = JSON.stringify(
          (
            (await (
              await client.query({
                query: `SELECT * FROM ${database}.${model.tableName} WHERE sessionId LIKE 's-after-%'`,
                format: "JSON",
              })
            ).json()) as { data: Array<JSONObject> }
          ).data,
        );

        expect(stored.length).toBeGreaterThan(2);

        for (const secret of [
          PLANTED["githubToken"]!,
          PLANTED["password"]!,
          PLANTED["logToken"]!,
          PLANTED["spanToken"]!,
        ]) {
          expect(stored).not.toContain(secret);
        }
      }

      // A scan of what came since the rules: no secret at any place that held one.
      const after: TelemetryStoreScan = await scanSince(ruleMadeAt);

      for (const place of SECRET_PLACES) {
        expect({
          location: place.location,
          types: typesAt(after, place.location).filter(
            (dataTypeId: string): boolean => {
              return dataTypeId === place.dataTypeId;
            },
          ),
        }).toEqual({ location: place.location, types: [] });
      }

      // The email waits for a person: the next sessions still carry it.
      expect(typesAt(after, EMAIL_PLACE.location)).toContain(
        EMAIL_PLACE.dataTypeId,
      );
    });
  },
);

describe("Session replay scrub proof ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
