import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  echoStatement,
  echoStatementToShards,
  readStatementValues,
} from "../../../../Helpers/StatementEcho";
import ExceptionInstance from "../../../../../Models/AnalyticsModels/ExceptionInstance";
import Log from "../../../../../Models/AnalyticsModels/Log";
import Metric from "../../../../../Models/AnalyticsModels/Metric";
import RumSession from "../../../../../Models/AnalyticsModels/RumSession";
import Span from "../../../../../Models/AnalyticsModels/Span";
import AnalyticsDatabaseService, {
  Results,
} from "../../../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import { ContentScanOptions } from "../../../../../Server/Utils/DataSecurity/DataSecurityScanTypes";
import {
  foldAttributeKey,
  readTelemetryRecordValues,
  TELEMETRY_SCAN_MAX_KEY_LENGTH,
  TelemetryRecordValue,
  TelemetrySampleCaps,
  TelemetrySampleSource,
} from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetryDataScanner";
import {
  buildOccurrenceMatcher,
  buildTelemetryOccurrenceStatement,
  findTelemetryFindingOccurrences,
  foldedKeyPattern,
  getOccurrenceModel,
  getOccurrenceReadLimit,
  getTelemetryStoreOwnerId,
  keyMatchOf,
  MAX_OCCURRENCES,
  OCCURRENCE_EVENT_RECORDS_PER_READ,
  OCCURRENCE_RECORDS_PER_READ,
  OCCURRENCE_WINDOW_IN_DAYS,
  OccurrencePlan,
  planOccurrenceRead,
  planOccurrenceSearch,
  readOccurrenceRows,
  SAMPLE_WINDOW_IN_MINUTES,
  SAMPLED_ROWS_PER_RECORD,
  buildOccurrenceExcerptReader,
  getOccurrencePrefilter,
  OccurrenceSearch,
  buildMetricNameReader,
  isKeptRecordReadNarrowed,
  SAMPLED_ROWS_PER_METRIC_RECORD,
} from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetryFindingOccurrences";
import logger from "../../../../../Server/Utils/Logger";
import {
  DataSecurityFindingOccurrence,
  DataSecurityFindingOccurrences,
  DataSecurityOccurrenceExcerptPart,
  DataSecurityOccurrenceExcerptPartKind,
  DataSecurityOccurrenceRecordKind,
  DataSecurityOccurrencesSource,
} from "../../../../../Types/DataSecurity/DataSecurityApiTypes";
import { DataStoreKind } from "../../../../../Types/DataSecurity/DataStoreKind";
import { FindingSampleRecord } from "../../../../../Types/DataSecurity/FindingSampleRecord";
import { getDataTypePrefilter } from "../../../../../Utils/DataSecurity/DetectorPrefilter";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { compileCustomDataType } from "../../../../../Utils/DataSecurity/CustomDataTypeDetector";
import { ScanDetector } from "../../../../../Utils/DataSecurity/TextScanner";
import { generatedTexts } from "../../../../Helpers/GeneratedTexts";
import { SeededRandom, seededRandom } from "../../../../Helpers/SeededRandom";

/*
 * THE RECORDS A TELEMETRY FINDING'S DATA WAS SEEN IN (issue #5594).
 *
 * "Show me actual data like traces / logs ... so I see it happening":
 * for a finding - a data type at a location of one service's telemetry -
 * the newest records that carry it there, each with what opens it and the
 * value masked as a finding's samples are. Read without a database: the
 * statement is checked for what binds it, and the rows ClickHouse would
 * answer (tuples as arrays, 64-bit numbers quoted) are matched as the scan
 * would read them.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000000d7001",
);
const SERVICE: string = "0192f1a0-0000-7000-8000-0000000da101";
const WEB_APP: string = "0192f1a0-0000-7000-8000-0000000db101";
const NOW: Date = new Date(Date.UTC(2026, 10, 3, 12, 0, 0));

const EMAIL: string = "jane.doe@acme-corp.com";
const MASKED_EMAIL: string = "j***@a********.com";
const CARD: string = "4539 1488 0343 6467";
const TEST_CARD: string = "4242 4242 4242 4242";
const GITHUB_TOKEN: string = "ghp_R8sK2mQ9vX4tL7wN1pZ6cB3yH5jD0fG2aE8u";
const IP: string = "81.2.69.160";

const PROJECT_PARAMETER: RegExp = /projectId = \{(p\d+):String\}/;
const WINDOW_START: RegExp = /(?:time|startTime) >= \{(p\d+):DateTime64\(9\)\}/;
const WINDOW_END: RegExp = /(?:time|startTime) <= \{(p\d+):DateTime64\(9\)\}/;
const OWNERS_IN: RegExp =
  /(?:primaryEntityId|rumApplicationId) IN \(\{(p\d+):Array\(String\)\}\)/;
const LIMIT: RegExp = /DESC LIMIT \{(p\d+):Int32\}/;

const CAPS: TelemetrySampleCaps = {
  textLength: 8192,
  attributeValueLength: 4096,
  attributesPerRecord: 128,
  eventsPerSpan: 16,
  attributesPerEvent: 32,
};

function parameterAfter(statement: Statement, pattern: RegExp): unknown {
  const match: RegExpMatchArray | null = statement.query.match(pattern);

  expect(match).not.toBeNull();

  return statement.query_params[match![1]!];
}

/*
 * A statement's values as the query reads them: the data type's patterns are
 * sent kept out of ClickHouse's records (#11623), hex, decoded here.
 */
function parameterValues(statement: Statement): Array<unknown> {
  return readStatementValues(statement);
}

function options(
  overrides: Partial<ContentScanOptions> = {},
): ContentScanOptions {
  return {
    limits: {
      maxObjects: 2000,
      maxBytesPerObject: 65536,
      maxBytesTotal: 52428800,
      maxRowsPerTable: 1000,
      maxTables: 200,
      deadline: new Date(NOW.getTime() + 60 * 60 * 1000),
    },
    customDetectors: [],
    extraHints: [],
    disabledDataTypeIds: new Set(),
    allowedValues: new Set(),
    exclusions: [],
    fingerprintKey: "test-key",
    ...overrides,
  };
}

function plan(kind: DataStoreKind, location: string): OccurrencePlan {
  const planned: OccurrencePlan | null = planOccurrenceRead(kind, location);

  expect(planned).not.toBeNull();

  return planned!;
}

function statementFor(
  kind: DataStoreKind,
  location: string,
  ownerId: string = SERVICE,
): Statement {
  const planned: OccurrencePlan = plan(kind, location);

  return buildTelemetryOccurrenceStatement({
    projectId: PROJECT_ID,
    since: new Date(NOW.getTime() - OCCURRENCE_WINDOW_IN_DAYS * 86_400_000),
    until: NOW,
    plan: planned,
    ownerId,
    limit: getOccurrenceReadLimit(planned),
    caps: CAPS,
  });
}

function rowAt(minutesAgo: number, row: JSONObject): JSONObject {
  return {
    ownerId: SERVICE,
    // ClickHouse quotes a 64-bit number in JSON.
    recordTime: String(NOW.getTime() - minutesAgo * 60_000),
    ...row,
  };
}

function matcherFor(
  dataTypeId: string,
  location: string,
  scanOptions: ContentScanOptions = options(),
): (value: string) => string | null {
  return buildOccurrenceMatcher({
    dataTypeId,
    location,
    options: scanOptions,
  });
}

function read(data: {
  kind: DataStoreKind;
  location: string;
  dataTypeId: string;
  rows: Array<JSONObject>;
  ownerId?: string | undefined;
  max?: number | undefined;
}): { occurrences: Array<DataSecurityFindingOccurrence>; recordsRead: number } {
  return readOccurrenceRows({
    plan: plan(data.kind, data.location),
    rows: data.rows,
    location: data.location,
    ownerId: data.ownerId || SERVICE,
    caps: CAPS,
    maskIfFound: matcherFor(data.dataTypeId, data.location),
    max: data.max || MAX_OCCURRENCES,
  });
}

describe("which records and which part of them a finding's location is in", () => {
  test("a service's logs: the body, or an attribute", () => {
    expect(planOccurrenceRead(DataStoreKind.TelemetryLogs, "body")).toEqual({
      source: TelemetrySampleSource.Logs,
      read: { kind: "text", column: "body" },
    });
    expect(
      planOccurrenceRead(DataStoreKind.TelemetryLogs, "attributes.user.email"),
    ).toEqual({
      source: TelemetrySampleSource.Logs,
      read: { kind: "pairs", column: "attributes", key: "user.email" },
    });
  });

  test("a service's traces: an attribute, or an event's attribute", () => {
    expect(
      planOccurrenceRead(DataStoreKind.TelemetryTraces, "attributes.user.pps"),
    ).toEqual({
      source: TelemetrySampleSource.Traces,
      read: { kind: "pairs", column: "attributes", key: "user.pps" },
    });
    expect(
      planOccurrenceRead(DataStoreKind.TelemetryTraces, "events.login.token"),
    ).toEqual({
      source: TelemetrySampleSource.Traces,
      read: { kind: "events", needle: "token" },
    });
    expect(
      planOccurrenceRead(DataStoreKind.TelemetryTraces, "events.batch.items[]"),
    ).toEqual({
      source: TelemetrySampleSource.Traces,
      read: { kind: "events", needle: "items" },
    });
  });

  test("a service's exceptions: the message, the stack trace, or an attribute", () => {
    for (const location of ["message", "stackTrace"]) {
      expect(
        planOccurrenceRead(DataStoreKind.TelemetryExceptions, location),
      ).toEqual({
        source: TelemetrySampleSource.Exceptions,
        read: { kind: "text", column: location },
      });
    }

    expect(
      planOccurrenceRead(
        DataStoreKind.TelemetryExceptions,
        "attributes.order.card",
      ),
    ).toEqual({
      source: TelemetrySampleSource.Exceptions,
      read: { kind: "pairs", column: "attributes", key: "order.card" },
    });
  });

  test("a service's AI conversations: what was said, by its key alone; every other attribute under attributes.", () => {
    expect(
      planOccurrenceRead(
        DataStoreKind.TelemetryAiConversations,
        "gen_ai.input.messages",
      ),
    ).toEqual({
      source: TelemetrySampleSource.AiConversations,
      read: {
        kind: "pairs",
        column: "attributes",
        key: "gen_ai.input.messages",
      },
    });
    expect(
      planOccurrenceRead(
        DataStoreKind.TelemetryAiConversations,
        "attributes.user.email",
      ),
    ).toEqual({
      source: TelemetrySampleSource.AiConversations,
      read: { kind: "pairs", column: "attributes", key: "user.email" },
    });
    expect(
      planOccurrenceRead(
        DataStoreKind.TelemetryAiConversations,
        "events.gen_ai.user.message.content",
      ),
    ).toEqual({
      source: TelemetrySampleSource.AiConversations,
      read: { kind: "events", needle: "content" },
    });
  });

  test("a RUM application's session replays: its logs', spans' and sessions' attributes, traits and label", () => {
    const replays: DataStoreKind = DataStoreKind.TelemetrySessionReplays;

    expect(planOccurrenceRead(replays, "logs.attributes.user.email")).toEqual({
      source: TelemetrySampleSource.RumLogs,
      read: { kind: "pairs", column: "attributes", key: "user.email" },
    });
    expect(planOccurrenceRead(replays, "spans.attributes.http.url")).toEqual({
      source: TelemetrySampleSource.RumSpans,
      read: { kind: "pairs", column: "attributes", key: "http.url" },
    });
    expect(planOccurrenceRead(replays, "sessions.attributes.plan")).toEqual({
      source: TelemetrySampleSource.RumSessions,
      read: { kind: "pairs", column: "attributes", key: "plan" },
    });
    expect(
      planOccurrenceRead(replays, "sessions.identifiedUserTraits.email"),
    ).toEqual({
      source: TelemetrySampleSource.RumSessions,
      read: { kind: "pairs", column: "identifiedUserTraits", key: "email" },
    });
    expect(planOccurrenceRead(replays, "sessions.identifiedUserLabel")).toEqual(
      {
        source: TelemetrySampleSource.RumSessions,
        read: { kind: "text", column: "identifiedUserLabel" },
      },
    );
  });

  test("a location no record has, or a store that is not telemetry, has no records", () => {
    expect(planOccurrenceRead(DataStoreKind.TelemetryLogs, "message")).toBe(
      null,
    );
    expect(planOccurrenceRead(DataStoreKind.TelemetryLogs, "attributes.")).toBe(
      null,
    );
    expect(planOccurrenceRead(DataStoreKind.TelemetryTraces, "body")).toBe(
      null,
    );
    expect(planOccurrenceRead(DataStoreKind.TelemetryTraces, "events.")).toBe(
      null,
    );
    expect(
      planOccurrenceRead(DataStoreKind.TelemetrySessionReplays, "sessions.x"),
    ).toBe(null);
    expect(planOccurrenceRead(DataStoreKind.TelemetryLogs, "")).toBe(null);
    expect(planOccurrenceRead(DataStoreKind.TelemetryLogs, null)).toBe(null);
    expect(
      planOccurrenceRead(DataStoreKind.AwsS3Bucket, "attributes.user.email"),
    ).toBe(null);
    expect(planOccurrenceRead(undefined, "body")).toBe(null);
  });

  test("each signal's records are read with the permissions of the table they are rows of", () => {
    expect(getOccurrenceModel(TelemetrySampleSource.Logs)).toBe(Log);
    expect(getOccurrenceModel(TelemetrySampleSource.RumLogs)).toBe(Log);
    expect(getOccurrenceModel(TelemetrySampleSource.Traces)).toBe(Span);
    expect(getOccurrenceModel(TelemetrySampleSource.AiConversations)).toBe(
      Span,
    );
    expect(getOccurrenceModel(TelemetrySampleSource.RumSpans)).toBe(Span);
    expect(getOccurrenceModel(TelemetrySampleSource.Exceptions)).toBe(
      ExceptionInstance,
    );
    expect(getOccurrenceModel(TelemetrySampleSource.RumSessions)).toBe(
      RumSession,
    );
  });
});

describe("the keys a folded key stands for", () => {
  test("a numbered part is any number", () => {
    const pattern: RegExp = new RegExp(
      foldedKeyPattern("gen_ai.prompt[].content"),
    );

    expect(foldedKeyPattern("gen_ai.prompt[].content")).toBe(
      "^gen_ai\\.prompt\\.[0-9]+\\.content$",
    );
    expect(pattern.test("gen_ai.prompt.0.content")).toBe(true);
    expect(pattern.test("gen_ai.prompt.12.content")).toBe(true);
    expect(pattern.test("gen_ai.prompt.x.content")).toBe(false);
    expect(pattern.test("gen_ai.prompt.0.content.extra")).toBe(false);
    expect(pattern.test("xgen_ai.prompt.0.content")).toBe(false);
  });

  test("a leading or repeated numbered part, and a key's own regular expression characters", () => {
    expect(foldedKeyPattern("[].email")).toBe("^[0-9]+\\.email$");
    expect(foldedKeyPattern("matrix[][]")).toBe("^matrix\\.[0-9]+\\.[0-9]+$");
    expect(foldedKeyPattern("a(b)+c|d*e?{1}^$\\[]")).toBe(
      "^a\\(b\\)\\+c\\|d\\*e\\?\\{1\\}\\^\\$\\\\\\.[0-9]+$",
    );
    expect(new RegExp(foldedKeyPattern("a.b[]")).test("aXb.1")).toBe(false);
  });

  test("every key the scan folds is one of the keys its folded key stands for", () => {
    const random: SeededRandom = seededRandom(5594);
    const words: Array<string> = generatedTexts(400, 5594, [
      "a",
      "b",
      "_",
      "-",
      "(",
      "+",
      "$",
      "x",
      "?",
      "[",
      "]",
    ]);

    for (let index: number = 0; index < 400; index++) {
      const parts: Array<string> = [];
      const length: number = 1 + random(5);

      for (let part: number = 0; part < length; part++) {
        parts.push(
          random(3) === 0
            ? String(random(1000))
            : words[(index + part) % words.length] || "w",
        );
      }

      const key: string = parts.join(".");
      const folded: string = foldAttributeKey(key);

      // A word that holds "[]" itself reads as a numbered part: left aside.
      if (
        parts.some((part: string): boolean => {
          return part.includes("[]");
        })
      ) {
        continue;
      }

      expect([key, new RegExp(foldedKeyPattern(folded)).test(key)]).toEqual([
        key,
        true,
      ]);
    }
  });

  test("a key is found as it is, as the numbered keys it folds, or as the keys a cut key starts", () => {
    expect(keyMatchOf("user.email")).toEqual({
      kind: "exact",
      key: "user.email",
    });
    expect(keyMatchOf("items[].email")).toEqual({
      kind: "pattern",
      pattern: "^items\\.[0-9]+\\.email$",
    });

    const long: string = "k".repeat(TELEMETRY_SCAN_MAX_KEY_LENGTH + 40);

    expect(keyMatchOf(long)).toEqual({
      kind: "prefix",
      prefix: "k".repeat(TELEMETRY_SCAN_MAX_KEY_LENGTH),
    });
  });
});

describe("the statement", () => {
  const CASES: Array<[DataStoreKind, string, string]> = [
    [DataStoreKind.TelemetryLogs, "body", SERVICE],
    [DataStoreKind.TelemetryLogs, "attributes.user.email", SERVICE],
    [DataStoreKind.TelemetryTraces, "attributes.user.pps", SERVICE],
    [DataStoreKind.TelemetryTraces, "events.login.token", SERVICE],
    [DataStoreKind.TelemetryExceptions, "message", SERVICE],
    [
      DataStoreKind.TelemetryAiConversations,
      "gen_ai.prompt[].content",
      SERVICE,
    ],
    [DataStoreKind.TelemetrySessionReplays, "logs.attributes.email", WEB_APP],
    [DataStoreKind.TelemetrySessionReplays, "spans.attributes.email", WEB_APP],
    [
      DataStoreKind.TelemetrySessionReplays,
      "sessions.identifiedUserTraits.email",
      WEB_APP,
    ],
  ];

  test.each(CASES)(
    "%s at %s is the project's, the owner's and the window's, newest first, bound as parameters",
    (kind: DataStoreKind, location: string, ownerId: string) => {
      const statement: Statement = statementFor(kind, location, ownerId);

      expect(statement.query.startsWith("SELECT ")).toBe(true);
      expect(parameterAfter(statement, PROJECT_PARAMETER)).toBe(
        PROJECT_ID.toString(),
      );
      expect(statement.query).not.toContain(PROJECT_ID.toString());
      expect(statement.query).not.toContain(ownerId);
      expect(parameterAfter(statement, OWNERS_IN)).toEqual([ownerId]);
      expect(statement.query).toContain("retentionDate >= now()");
      expect(String(parameterAfter(statement, WINDOW_START))).toMatch(
        /^2026-10-27 12:00:00/,
      );
      expect(String(parameterAfter(statement, WINDOW_END))).toMatch(
        /^2026-11-03 12:00:00/,
      );
      expect(statement.query).toMatch(/ORDER BY (time|startTime) DESC LIMIT/);
      expect(parameterAfter(statement, LIMIT)).toBe(
        location.startsWith("events.")
          ? OCCURRENCE_EVENT_RECORDS_PER_READ
          : OCCURRENCE_RECORDS_PER_READ,
      );
      expect(statement.query).toContain("max_execution_time = 20");
      expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
      expect(statement.query).toContain("max_result_bytes");
      expect(statement.query).toContain("toUnixTimestamp64Milli(toDateTime64(");
    },
  );

  test("a log's body: the body, cut in the database, of logs that have one", () => {
    const statement: Statement = statementFor(
      DataStoreKind.TelemetryLogs,
      "body",
    );

    expect(statement.query).toContain("FROM ");
    expect(statement.query).toContain("LogItemV3");
    expect(statement.query).toMatch(
      /substringUTF8\(body, 1, \{p\d+:Int32\}\) AS readBody/,
    );
    expect(statement.query).toContain(" AND body != ''");
    // The line's own id too, which opens that very line (#9793).
    expect(statement.query).toContain(
      "traceId AS readTraceId, spanId AS readSpanId, severityText AS readSeverity, _id AS readLogId",
    );
    // A Service's lines (#12641 writes the type so its index can skip).
    expect(statement.query).toContain(
      "(assumeNotNull(primaryEntityType) IN ('', ",
    );
    expect(parameterValues(statement)).toContain(8192);
    expect(statement.query).not.toContain("readAttributes");
  });

  test("an attribute: the one value under its key, of records that have the key - the key bound, never written into the query", () => {
    const key: string = "user'); DROP TABLE x; --";
    const statement: Statement = statementFor(
      DataStoreKind.TelemetryLogs,
      `attributes.${key}`,
    );

    expect(statement.query).toMatch(
      /\[tuple\(\{p\d+:String\}, substringUTF8\(attributes\[\{p\d+:String\}\], 1, \{p\d+:Int32\}\)\)\] AS readAttributes/,
    );
    expect(statement.query).toMatch(
      / AND mapContains\(attributes, \{p\d+:String\}\)/,
    );
    expect(statement.query).not.toContain("DROP TABLE");
    expect(
      parameterValues(statement).filter((value: unknown): boolean => {
        return value === key;
      }).length,
    ).toBe(3);
  });

  test("a folded key: the pairs whose key is one of the keys it stands for", () => {
    const statement: Statement = statementFor(
      DataStoreKind.TelemetryAiConversations,
      "gen_ai.prompt[].content",
    );

    expect(statement.query).toContain("isLlmSpan = 1");
    expect(statement.query).toMatch(
      /arrayFilter\(kv -> match\(tupleElement\(kv, 1\), \{p\d+:String\}\), arrayZip\(mapKeys\(attributes\), mapValues\(attributes\)\)\)/,
    );
    expect(statement.query).toMatch(
      / AND arrayExists\(k -> match\(k, \{p\d+:String\}\), mapKeys\(attributes\)\)/,
    );
    expect(parameterValues(statement)).toContain(
      "^gen_ai\\.prompt\\.[0-9]+\\.content$",
    );
    expect(statement.query).toContain("substringUTF8(name, 1,");
  });

  test("a key the scan cut short: the pairs whose key it starts", () => {
    const long: string = "k".repeat(TELEMETRY_SCAN_MAX_KEY_LENGTH);
    const statement: Statement = statementFor(
      DataStoreKind.TelemetryTraces,
      `attributes.${long}`,
    );

    expect(statement.query).toContain("isLlmSpan = 0");
    expect(statement.query).toMatch(
      / AND arrayExists\(k -> startsWith\(k, \{p\d+:String\}\), mapKeys\(attributes\)\)/,
    );
    expect(parameterValues(statement)).toContain(long);
  });

  test("an event's attribute: the events holding the key's text, parsed in the database", () => {
    const statement: Statement = statementFor(
      DataStoreKind.TelemetryTraces,
      "events.login.token",
    );

    expect(statement.query).toMatch(
      /arrayFilter\(e -> position\(e, \{p\d+:String\}\) > 0, JSONExtractArrayRaw\(events\)\)/,
    );
    expect(statement.query).toMatch(
      / AND position\(events, \{p\d+:String\}\) > 0/,
    );
    expect(statement.query).toContain("AS readEvents");
    expect(parameterValues(statement)).toContain("token");
  });

  test("an exception: the message, its group and its type", () => {
    const statement: Statement = statementFor(
      DataStoreKind.TelemetryExceptions,
      "message",
    );

    expect(statement.query).toContain("ExceptionItemV3");
    expect(statement.query).toContain("fingerprint AS readFingerprint");
    expect(statement.query).toContain("substringUTF8(exceptionType, 1,");
    expect(statement.query).toContain(" AND message != ''");
  });

  test("a RUM application's records: its own, with the session each belongs to", () => {
    const spans: Statement = statementFor(
      DataStoreKind.TelemetrySessionReplays,
      "spans.attributes.email",
      WEB_APP,
    );
    const sessions: Statement = statementFor(
      DataStoreKind.TelemetrySessionReplays,
      "sessions.identifiedUserTraits.email",
      WEB_APP,
    );

    expect(parameterValues(spans)).toContain("RealUserMonitor");
    expect(spans.query).toContain("SpanItemV3");
    expect(spans.query).toContain("sessionId AS readSessionId");
    expect(sessions.query).toContain("RumSessionV1");
    expect(sessions.query).toContain("rumApplicationId IN");
    expect(sessions.query).toContain("sessionId AS readSessionId");
    expect(sessions.query).toMatch(
      /mapContains\(identifiedUserTraits, \{p\d+:String\}\)/,
    );
    expect(sessions.query).toContain("AS readTraits");
  });
});

describe("which values are the finding's data type, and how they read", () => {
  test("a real value is masked as a finding's samples are", () => {
    expect(matcherFor("email-address", "attributes.user.email")(EMAIL)).toBe(
      MASKED_EMAIL,
    );
    expect(matcherFor("credit-card-number", "attributes.card")(CARD)).toBe(
      "**** **** **** 6467",
    );
    expect(matcherFor("github-token", "attributes.config")(GITHUB_TOKEN)).toBe(
      "ghp_************aE8u",
    );
    expect(matcherFor("ip-address", "attributes.client.ip")(IP)).toBe(
      "81.***.***.***",
    );
  });

  test("the value inside a longer text is found and only it is masked", () => {
    expect(
      matcherFor("email-address", "body")(`Signed up ${EMAIL} from the app`),
    ).toBe(MASKED_EMAIL);
  });

  test("a value that is not the data type, a test value, or a value the project allows is none", () => {
    expect(
      matcherFor("email-address", "attributes.user.email")("anonymous"),
    ).toBe(null);
    expect(
      matcherFor("email-address", "attributes.user.email")("jane@example.com"),
    ).toBe(null);
    expect(matcherFor("credit-card-number", "attributes.card")(TEST_CARD)).toBe(
      null,
    );
    expect(
      matcherFor(
        "email-address",
        "attributes.user.email",
        options({ allowedValues: new Set([EMAIL]) }),
      )(EMAIL),
    ).toBe(null);
  });

  test("only the finding's own data type counts: a card number is no email", () => {
    expect(matcherFor("email-address", "attributes.card")(CARD)).toBe(null);
    expect(
      matcherFor("credit-card-number", "attributes.user.email")(EMAIL),
    ).toBe(null);
  });

  test("a masked value a scrub rule wrote at ingest is no longer the data type", () => {
    expect(
      matcherFor("email-address", "attributes.user.email")("[REDACTED]"),
    ).toBe(null);
    expect(matcherFor("credit-card-number", "attributes.card")("****")).toBe(
      null,
    );
  });

  test("a project's own data type is found with its own detector", () => {
    const employee: ScanDetector | null = compileCustomDataType({
      dataTypeId: "custom:employee",
      pattern: "EMP-[0-9]{6}",
    });
    const scanOptions: ContentScanOptions = options({
      customDetectors: [employee!],
    });

    expect(
      matcherFor(
        "custom:employee",
        "attributes.staff",
        scanOptions,
      )("EMP-123456"),
    ).toBe("***-**3456");
    expect(
      matcherFor("custom:other", "attributes.staff", scanOptions)("EMP-123456"),
    ).toBe(null);
  });

  test("a data type found by a field's name is the field's plausible values", () => {
    expect(
      matcherFor("person-name", "attributes.user.first_name")("Alice"),
    ).toBe("A****");
  });
});

describe("reading the rows", () => {
  test("the newest records whose value at the location is the data type, one each, with what opens them", () => {
    const result: {
      occurrences: Array<DataSecurityFindingOccurrence>;
      recordsRead: number;
    } = read({
      kind: DataStoreKind.TelemetryTraces,
      location: "attributes.user.email",
      dataTypeId: "email-address",
      rows: [
        rowAt(3, {
          readTraceId: "4bf92f3577b34da6a3ce929d0e0e4736",
          readSpanId: "00f067aa0ba902b7",
          readName: "POST /api/signup",
          readAttributes: [["user.email", EMAIL]],
        }),
        rowAt(4, {
          readTraceId: "trace-2",
          readSpanId: "span-2",
          readName: "GET /me",
          readAttributes: [["user.email", "anonymous"]],
        }),
        rowAt(9, {
          readTraceId: "trace-3",
          readSpanId: "",
          readName: "",
          readAttributes: [["user.email", "kai.wu@acme-corp.com"]],
        }),
      ],
    });

    expect(result.recordsRead).toBe(3);
    expect(result.occurrences).toEqual([
      {
        time: new Date(NOW.getTime() - 3 * 60_000).toISOString(),
        recordKind: DataSecurityOccurrenceRecordKind.Span,
        serviceId: SERVICE,
        traceId: "4bf92f3577b34da6a3ce929d0e0e4736",
        spanId: "00f067aa0ba902b7",
        name: "POST /api/signup",
        maskedValue: MASKED_EMAIL,
      },
      {
        time: new Date(NOW.getTime() - 9 * 60_000).toISOString(),
        recordKind: DataSecurityOccurrenceRecordKind.Span,
        serviceId: SERVICE,
        traceId: "trace-3",
        maskedValue: "k***@a********.com",
      },
    ]);
  });

  test("never more than asked for", () => {
    const rows: Array<JSONObject> = [];

    for (let index: number = 0; index < 40; index++) {
      rows.push(rowAt(index, { readAttributes: [["user.email", EMAIL]] }));
    }

    const result: {
      occurrences: Array<DataSecurityFindingOccurrence>;
      recordsRead: number;
    } = read({
      kind: DataStoreKind.TelemetryLogs,
      location: "attributes.user.email",
      dataTypeId: "email-address",
      rows,
      max: 4,
    });

    expect(result.occurrences.length).toBe(4);
    expect(result.recordsRead).toBe(4);
    expect(MAX_OCCURRENCES).toBe(10);
  });

  test("a log line: its severity, its trace when it has one", () => {
    const [occurrence] = read({
      kind: DataStoreKind.TelemetryLogs,
      location: "body",
      dataTypeId: "credit-card-number",
      rows: [
        rowAt(1, {
          readTraceId: "trace-1",
          readSpanId: "span-1",
          readSeverity: "Error",
          readBody: `Charge failed for ${CARD}`,
        }),
      ],
    }).occurrences;

    expect(occurrence).toEqual({
      time: new Date(NOW.getTime() - 60_000).toISOString(),
      recordKind: DataSecurityOccurrenceRecordKind.Log,
      serviceId: SERVICE,
      traceId: "trace-1",
      spanId: "span-1",
      severity: "Error",
      maskedValue: "**** **** **** 6467",
    });
  });

  test("a log line names its own id, which opens that very line (#9793); anything that is not an id is left out", () => {
    const LOG_ID: string = "0192f1a0-0000-7000-8000-00000009793a";
    const occurrences: Array<DataSecurityFindingOccurrence> = read({
      kind: DataStoreKind.TelemetryLogs,
      location: "body",
      dataTypeId: "credit-card-number",
      rows: [
        rowAt(1, {
          readLogId: LOG_ID,
          readSeverity: "Error",
          readBody: `Charge failed for ${CARD}`,
        }),
        rowAt(2, {
          readLogId: "not-an-id",
          readBody: `Charge failed again for ${CARD}`,
        }),
      ],
    }).occurrences;

    expect(occurrences[0]?.logId).toBe(LOG_ID);
    expect(occurrences[1]?.logId).toBeUndefined();

    // A RUM application's line names its id too.
    expect(
      read({
        kind: DataStoreKind.TelemetrySessionReplays,
        location: "logs.attributes.email",
        dataTypeId: "email-address",
        ownerId: WEB_APP,
        rows: [
          rowAt(1, {
            ownerId: WEB_APP,
            readLogId: LOG_ID,
            readSessionId: "session-1",
            readAttributes: [["email", EMAIL]],
          }),
        ],
      }).occurrences[0]?.logId,
    ).toBe(LOG_ID);

    // A span is no line: an id beside it is never taken for one.
    expect(
      read({
        kind: DataStoreKind.TelemetryTraces,
        location: "attributes.user.email",
        dataTypeId: "email-address",
        rows: [
          rowAt(1, {
            readLogId: LOG_ID,
            readTraceId: "trace-1",
            readSpanId: "span-1",
            readAttributes: [["user.email", EMAIL]],
          }),
        ],
      }).occurrences[0]?.logId,
    ).toBeUndefined();
  });

  test("an exception: its group and its type", () => {
    const [occurrence] = read({
      kind: DataStoreKind.TelemetryExceptions,
      location: "message",
      dataTypeId: "email-address",
      rows: [
        rowAt(2, {
          readTraceId: "",
          readSpanId: "",
          readFingerprint: "fp-123",
          readName: "PaymentDeclined",
          readMessage: `Could not charge ${EMAIL}`,
          readStackTrace: "at pay (pay.js:10:5)",
        }),
      ],
    }).occurrences;

    expect(occurrence).toMatchObject({
      recordKind: DataSecurityOccurrenceRecordKind.Exception,
      fingerprint: "fp-123",
      name: "PaymentDeclined",
      maskedValue: MASKED_EMAIL,
    });
    expect(occurrence?.traceId).toBeUndefined();
  });

  test("what was said to a model, under a numbered key the location folds", () => {
    const [occurrence] = read({
      kind: DataStoreKind.TelemetryAiConversations,
      location: "gen_ai.prompt[].content",
      dataTypeId: "email-address",
      rows: [
        rowAt(1, {
          readTraceId: "trace-ai",
          readSpanId: "span-ai",
          readName: "chat claude-opus",
          readAttributes: [["gen_ai.prompt.3.content", `Write to ${EMAIL}`]],
        }),
      ],
    }).occurrences;

    expect(occurrence).toMatchObject({
      recordKind: DataSecurityOccurrenceRecordKind.AiCall,
      traceId: "trace-ai",
      name: "chat claude-opus",
      maskedValue: MASKED_EMAIL,
    });
  });

  test("an event's attribute, named as the scan names it", () => {
    const rows: Array<JSONObject> = [
      rowAt(1, {
        readTraceId: "trace-e",
        readSpanId: "span-e",
        readName: "login",
        readEvents: [
          ["exception", [["exception.message", `"bad ${GITHUB_TOKEN}"`]]],
          ["login", [["token", `"${GITHUB_TOKEN}"`]]],
        ],
      }),
    ];

    expect(
      read({
        kind: DataStoreKind.TelemetryTraces,
        location: "events.login.token",
        dataTypeId: "github-token",
        rows,
      }).occurrences[0]?.maskedValue,
    ).toBe("ghp_************aE8u");
    expect(
      read({
        kind: DataStoreKind.TelemetryTraces,
        location: "events.exception.exception.message",
        dataTypeId: "github-token",
        rows,
      }).occurrences.length,
    ).toBe(1);
    expect(
      read({
        kind: DataStoreKind.TelemetryTraces,
        location: "events.signup.token",
        dataTypeId: "github-token",
        rows,
      }).occurrences,
    ).toEqual([]);
  });

  test("a session the table keeps several versions of is one record, and belongs to its RUM application", () => {
    const result: {
      occurrences: Array<DataSecurityFindingOccurrence>;
      recordsRead: number;
    } = read({
      kind: DataStoreKind.TelemetrySessionReplays,
      location: "sessions.identifiedUserTraits.email",
      dataTypeId: "email-address",
      ownerId: WEB_APP,
      rows: [
        rowAt(1, {
          ownerId: WEB_APP,
          readSessionId: "session-1",
          readTraits: [["email", EMAIL]],
        }),
        rowAt(2, {
          ownerId: WEB_APP,
          readSessionId: "session-1",
          readTraits: [["email", EMAIL]],
        }),
        rowAt(3, {
          ownerId: WEB_APP,
          readSessionId: "session-2",
          readTraits: [["email", "kai.wu@acme-corp.com"]],
        }),
      ],
    });

    expect(result.recordsRead).toBe(2);
    expect(
      result.occurrences.map(
        (occurrence: DataSecurityFindingOccurrence): string => {
          return `${occurrence.recordKind} ${occurrence.sessionId} ${occurrence.rumApplicationId} ${occurrence.serviceId}`;
        },
      ),
    ).toEqual([
      `Session session-1 ${WEB_APP} undefined`,
      `Session session-2 ${WEB_APP} undefined`,
    ]);
  });

  test("OneUptime's own attributes are never a finding's", () => {
    expect(
      read({
        kind: DataStoreKind.TelemetryLogs,
        location: "attributes.oneuptime.user.email",
        dataTypeId: "email-address",
        rows: [rowAt(1, { readAttributes: [["oneuptime.user.email", EMAIL]] })],
      }).occurrences,
    ).toEqual([]);
  });

  test("a row without a time it was written is read but not shown", () => {
    const result: {
      occurrences: Array<DataSecurityFindingOccurrence>;
      recordsRead: number;
    } = read({
      kind: DataStoreKind.TelemetryLogs,
      location: "attributes.user.email",
      dataTypeId: "email-address",
      rows: [
        {
          ownerId: SERVICE,
          recordTime: "",
          readAttributes: [["user.email", EMAIL]],
        },
        {
          ownerId: SERVICE,
          recordTime: "nope",
          readAttributes: [["user.email", EMAIL]],
        },
      ],
    });

    expect(result).toEqual({ occurrences: [], recordsRead: 2 });
  });
});

describe("what a record holds, as the scan reads it", () => {
  test("a log: its body, then its attributes, empty values and OneUptime's own left out", () => {
    const values: Array<TelemetryRecordValue> | null =
      readTelemetryRecordValues(
        TelemetrySampleSource.Logs,
        {
          readBody: "hello",
          readAttributes: [
            ["user.email", EMAIL],
            ["empty", ""],
            ["oneuptime.service.name", "checkout"],
            ["items.0.sku", "A-1"],
          ],
        },
        CAPS,
      );

    expect(values).toEqual([
      { location: "body", locationKind: "Body", value: "hello" },
      {
        location: "attributes.user.email",
        locationKind: "Attribute",
        value: EMAIL,
        field: "user.email",
      },
      {
        location: "attributes.items[].sku",
        locationKind: "Attribute",
        value: "A-1",
        // The key as the record has it, for a record's excerpt.
        field: "items.0.sku",
      },
    ]);
  });

  test("a span event's attribute: its event's name and its key, for a record's excerpt", () => {
    expect(
      readTelemetryRecordValues(
        TelemetrySampleSource.Traces,
        {
          readAttributes: [],
          readEvents: [["login", [["token", `"${GITHUB_TOKEN}"`]]]],
        },
        CAPS,
      ),
    ).toEqual([
      {
        location: "events.login.token",
        locationKind: "Attribute",
        value: GITHUB_TOKEN,
        field: "token",
        event: "login",
      },
    ]);
  });

  test("an exception: its message, its stack trace, then its attributes", () => {
    expect(
      readTelemetryRecordValues(
        TelemetrySampleSource.Exceptions,
        {
          readMessage: "m",
          readStackTrace: "s",
          readAttributes: [["a", "1"]],
        },
        CAPS,
      )!.map((value: TelemetryRecordValue): string => {
        return value.location;
      }),
    ).toEqual(["message", "stackTrace", "attributes.a"]);
  });

  test("a session: its attributes, its user's traits, then its user's label", () => {
    expect(
      readTelemetryRecordValues(
        TelemetrySampleSource.RumSessions,
        {
          readAttributes: [["plan", "pro"]],
          readTraits: [["email", EMAIL]],
          readLabel: "Kai",
        },
        CAPS,
      )!.map((value: TelemetryRecordValue): string => {
        return `${value.location}:${value.locationKind}`;
      }),
    ).toEqual([
      "sessions.attributes.plan:Attribute",
      "sessions.identifiedUserTraits.email:Attribute",
      "sessions.identifiedUserLabel:Field",
    ]);
  });

  test("values are cut as the scan cuts them", () => {
    const values: Array<TelemetryRecordValue> | null =
      readTelemetryRecordValues(
        TelemetrySampleSource.Logs,
        { readBody: "x".repeat(50), readAttributes: [["k", "y".repeat(50)]] },
        { ...CAPS, textLength: 10, attributeValueLength: 5 },
      );

    expect(
      values!.map((value: TelemetryRecordValue): number => {
        return value.value.length;
      }),
    ).toEqual([10, 5]);
  });

  test("a source with no records is none", () => {
    expect(
      readTelemetryRecordValues("Nothing" as TelemetrySampleSource, {}, CAPS),
    ).toBe(null);
  });
});

describe("the owner a store's records are sent under", () => {
  test("a service's store: its service", () => {
    expect(
      getTelemetryStoreOwnerId({
        kind: DataStoreKind.TelemetryTraces,
        serviceId: new ObjectID(SERVICE),
        storeKey: `telemetry:${SERVICE}:Traces`,
      }),
    ).toBe(SERVICE);
    expect(
      getTelemetryStoreOwnerId({
        kind: DataStoreKind.TelemetryLogs,
        serviceId: null,
      }),
    ).toBe(null);
  });

  test("a session replay store: the RUM application its key names", () => {
    expect(
      getTelemetryStoreOwnerId({
        kind: DataStoreKind.TelemetrySessionReplays,
        storeKey: `telemetry:${WEB_APP}:Session Replays`,
      }),
    ).toBe(WEB_APP);
    expect(
      getTelemetryStoreOwnerId({
        kind: DataStoreKind.TelemetrySessionReplays,
        storeKey: "telemetry:not-an-id:Session Replays",
      }),
    ).toBe(null);
    expect(
      getTelemetryStoreOwnerId({
        kind: DataStoreKind.TelemetrySessionReplays,
        storeKey: `cloud:${WEB_APP}:x`,
      }),
    ).toBe(null);
    expect(
      getTelemetryStoreOwnerId({ kind: DataStoreKind.TelemetrySessionReplays }),
    ).toBe(null);
  });
});

describe("findTelemetryFindingOccurrences", () => {
  let statements: Array<Statement> = [];
  let rows: Array<JSONObject> = [];
  let failure: Error | null = null;

  beforeEach(() => {
    statements = [];
    rows = [];
    failure = null;
    jest
      .spyOn(AnalyticsDatabaseService.prototype, "executeQuery")
      .mockImplementation((async (statement: Statement): Promise<Results> => {
        statements.push(statement);

        if (failure) {
          throw failure;
        }

        return {
          json: (): Promise<unknown> => {
            return Promise.resolve({ data: rows });
          },
        } as unknown as Results;
      }) as never);
    jest.spyOn(logger, "warn").mockImplementation((): void => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function find(
    location: string,
    scanOptions: ContentScanOptions = options(),
  ): Promise<DataSecurityFindingOccurrences> {
    return await findTelemetryFindingOccurrences({
      projectId: PROJECT_ID,
      plan: plan(DataStoreKind.TelemetryLogs, location),
      ownerId: SERVICE,
      location,
      dataTypeId: "email-address",
      options: scanOptions,
      now: NOW,
    });
  }

  test("one read of the last week, the records that carry it, and whether every record with a value there was read", async () => {
    rows = [
      rowAt(5, {
        readTraceId: "t",
        readSpanId: "s",
        readSeverity: "Info",
        readAttributes: [["user.email", EMAIL]],
      }),
      rowAt(6, { readAttributes: [["user.email", "nobody"]] }),
    ];

    const result: DataSecurityFindingOccurrences = await find(
      "attributes.user.email",
    );

    expect(statements.length).toBe(1);
    expect(result).toEqual({
      occurrences: [
        {
          time: new Date(NOW.getTime() - 5 * 60_000).toISOString(),
          recordKind: DataSecurityOccurrenceRecordKind.Log,
          serviceId: SERVICE,
          traceId: "t",
          spanId: "s",
          severity: "Info",
          maskedValue: MASKED_EMAIL,
          excerpt: {
            field: "user.email",
            parts: [
              {
                kind: DataSecurityOccurrenceExcerptPartKind.Match,
                text: MASKED_EMAIL,
              },
            ],
            isCutAtStart: false,
            isCutAtEnd: false,
          },
        },
      ],
      since: "2026-10-27T12:00:00.000Z",
      until: "2026-11-03T12:00:00.000Z",
      recordsRead: 2,
      isComplete: true,
      // No scan kept records for it, nor saw it: the newest of the last week.
      source: DataSecurityOccurrencesSource.Recent,
    });
  });

  test("a full read is not every record there was", async () => {
    for (let index: number = 0; index < OCCURRENCE_RECORDS_PER_READ; index++) {
      rows.push(rowAt(index, { readAttributes: [["user.email", "nobody"]] }));
    }

    const result: DataSecurityFindingOccurrences = await find(
      "attributes.user.email",
    );

    expect(result.isComplete).toBe(false);
    expect(result.occurrences).toEqual([]);
    expect(result.recordsRead).toBe(OCCURRENCE_RECORDS_PER_READ);
  });

  test("values are read as long as the project's scans read them", async () => {
    await find(
      "body",
      options({
        limits: { ...options().limits, maxBytesPerObject: 1000 },
      }),
    );

    expect(parameterValues(statements[0]!)).toContain(1000);
    expect(parameterValues(statements[0]!)).not.toContain(8192);
  });

  test("a read that fails says so in words a person can act on, and is logged", async () => {
    failure = new Error("Code: 159. DB::Exception: Timeout exceeded");

    await expect(find("attributes.user.email")).rejects.toEqual(
      new BadDataException(
        "Could not read these records just now. Try again in a minute.",
      ),
    );
    expect(logger.warn).toHaveBeenCalled();
  });
});

/*
 * WHERE A FINDING'S RECORDS ARE READ (issue #9549).
 *
 * "None of the newest records with a value here carries it (300 read)":
 * the records were looked for among a service's newest of the last week,
 * whatever the finding - one last seen twelve days ago had none there, and
 * a type seen in one sampled line of four hundred was not among a busy
 * service's newest three hundred. Now they are read where the evidence
 * is: the very records the last scan kept, or the hour it read, searched
 * by the type's own patterns in the database.
 */
describe("where a finding's records are read", () => {
  const KEPT_FIRST: FindingSampleRecord = {
    time: "2026-10-22T11:59:58.123Z",
    traceId: "4bf92f3577b34da6a3ce929d0e0e4736",
    spanId: "00f067aa0ba902b7",
  };
  const KEPT_SECOND: FindingSampleRecord = {
    time: "2026-10-22T11:41:00.000Z",
  };

  test("the records the last scan kept: their milliseconds, the newest's all of it", () => {
    const search: OccurrenceSearch = planOccurrenceSearch({
      now: NOW,
      sampleRecords: [KEPT_FIRST, KEPT_SECOND],
      lastSeenAt: new Date("2026-10-22T12:01:00.000Z"),
    });

    expect(search).toEqual({
      source: DataSecurityOccurrencesSource.SampledRecords,
      since: new Date("2026-10-22T11:41:00.000Z"),
      until: new Date("2026-10-22T11:59:58.124Z"),
      records: [KEPT_FIRST, KEPT_SECOND],
    });
  });

  test("a finding from before scans kept records: the hour the last scan read, before it last saw it", () => {
    const lastSeenAt: Date = new Date(NOW.getTime() - 12 * 86_400_000);

    expect(planOccurrenceSearch({ now: NOW, lastSeenAt })).toEqual({
      source: DataSecurityOccurrencesSource.SampleWindow,
      since: new Date(lastSeenAt.getTime() - SAMPLE_WINDOW_IN_MINUTES * 60_000),
      until: lastSeenAt,
      records: [],
    });
    // The hour a scan reads, and the minutes it takes to write what it found.
    expect(SAMPLE_WINDOW_IN_MINUTES).toBeGreaterThanOrEqual(60);
  });

  test("a finding no scan has seen: the newest records of the last week", () => {
    expect(planOccurrenceSearch({ now: NOW })).toEqual({
      source: DataSecurityOccurrencesSource.Recent,
      since: new Date(NOW.getTime() - OCCURRENCE_WINDOW_IN_DAYS * 86_400_000),
      until: NOW,
      records: [],
    });
    expect(
      planOccurrenceSearch({ now: NOW, lastSeenAt: new Date(NaN) }).source,
    ).toBe(DataSecurityOccurrencesSource.Recent);
  });

  test("a lookup of kept records reads only their milliseconds, a few rows each", () => {
    const planned: OccurrencePlan = plan(DataStoreKind.TelemetryLogs, "body");
    const statement: Statement = buildTelemetryOccurrenceStatement({
      projectId: PROJECT_ID,
      since: new Date(KEPT_SECOND.time),
      until: new Date(Date.parse(KEPT_FIRST.time) + 1),
      plan: planned,
      ownerId: SERVICE,
      limit: getOccurrenceReadLimit(planned, [KEPT_FIRST, KEPT_SECOND]),
      caps: CAPS,
      records: [KEPT_FIRST, KEPT_SECOND],
    });

    expect(statement.query).toMatch(
      /AND \(\(time >= \{(p\d+):DateTime64\(9\)\} AND time < \{(p\d+):DateTime64\(9\)\}\) OR \(time >= \{(p\d+):DateTime64\(9\)\} AND time < \{(p\d+):DateTime64\(9\)\}\)\)/,
    );

    const ranges: RegExpMatchArray = statement.query.match(
      /AND \(\(time >= \{(p\d+):DateTime64\(9\)\} AND time < \{(p\d+):DateTime64\(9\)\}\) OR/,
    )!;

    expect(String(statement.query_params[ranges[1]!])).toBe(
      "2026-10-22 11:59:58.123000000",
    );
    expect(String(statement.query_params[ranges[2]!])).toBe(
      "2026-10-22 11:59:58.124000000",
    );
    expect(parameterAfter(statement, LIMIT)).toBe(2 * SAMPLED_ROWS_PER_RECORD);
    expect(
      getOccurrenceReadLimit(planned, new Array(500).fill(KEPT_FIRST)),
    ).toBe(OCCURRENCE_RECORDS_PER_READ);
  });

  test("a log line kept with its id is looked up as that very line; one kept before ids, by its millisecond as before", () => {
    const LOG_ID: string = "0192f1a0-0000-7000-8000-00000009793a";
    const planned: OccurrencePlan = plan(DataStoreKind.TelemetryLogs, "body");
    const statement: Statement = buildTelemetryOccurrenceStatement({
      projectId: PROJECT_ID,
      since: new Date(KEPT_SECOND.time),
      until: new Date(Date.parse(KEPT_FIRST.time) + 1),
      plan: planned,
      ownerId: SERVICE,
      limit: getOccurrenceReadLimit(planned, [KEPT_FIRST, KEPT_SECOND]),
      caps: CAPS,
      records: [{ ...KEPT_FIRST, logId: LOG_ID }, KEPT_SECOND],
    });
    const lookups: RegExpMatchArray = statement.query.match(
      /AND \(\(_id = \{(p\d+):String\} AND time >= \{p\d+:DateTime64\(9\)\} AND time < \{p\d+:DateTime64\(9\)\}\) OR \(time >= \{p\d+:DateTime64\(9\)\} AND time < \{p\d+:DateTime64\(9\)\}\)\)/,
    )!;

    expect(lookups).not.toBeNull();
    // Bound, never written into the query.
    expect(statement.query_params[lookups[1]!]).toBe(LOG_ID);
    expect(statement.query).not.toContain(LOG_ID);

    // A trace's records never look a line's id up.
    const spans: OccurrencePlan = plan(
      DataStoreKind.TelemetryTraces,
      "attributes.user.email",
    );

    expect(
      buildTelemetryOccurrenceStatement({
        projectId: PROJECT_ID,
        since: new Date(KEPT_SECOND.time),
        until: new Date(Date.parse(KEPT_FIRST.time) + 1),
        plan: spans,
        ownerId: SERVICE,
        limit: getOccurrenceReadLimit(spans, [KEPT_FIRST]),
        caps: CAPS,
        records: [{ ...KEPT_FIRST, logId: LOG_ID }],
      }).query,
    ).not.toContain("_id =");
  });

  test("a search asks the database only for records whose value could hold the type", () => {
    const ip: string = getDataTypePrefilter({ dataTypeId: "ip-address" })!;
    const statementWith: (location: string) => Statement = (
      location: string,
    ): Statement => {
      const planned: OccurrencePlan = plan(
        location.startsWith("events.")
          ? DataStoreKind.TelemetryTraces
          : DataStoreKind.TelemetryLogs,
        location,
      );

      return buildTelemetryOccurrenceStatement({
        projectId: PROJECT_ID,
        since: new Date(NOW.getTime() - 3_600_000),
        until: NOW,
        plan: planned,
        ownerId: SERVICE,
        limit: getOccurrenceReadLimit(planned),
        caps: CAPS,
        prefilter: ip,
      });
    };

    // A log's body: its first 8,192 characters, as the scan reads it.
    const body: Statement = statementWith("body");

    expect(body.query).toMatch(
      / AND body != '' AND match\(substringUTF8\(body, 1, \{p\d+:Int32\}\), unhex\(identity\(\{p\d+:String\}\)\)\)/,
    );
    expect(parameterValues(body)).toContain(ip);
    expect(parameterValues(body)).toContain(8192);
    expect(body.query).not.toContain(ip);
    /*
     * Kept out of ClickHouse's records (#11623): the type's patterns - a
     * project's own among them - are hex in system.query_log, in a shard's
     * query and in the plan lines.
     */
    expect(echoStatement(body)).not.toContain(ip);
    expect(echoStatementToShards(body)).not.toContain(ip);

    // One attribute: its value under its key, the key bound.
    expect(statementWith("attributes.client.addr").query).toMatch(
      / AND mapContains\(attributes, \{p\d+:String\}\) AND match\(substringUTF8\(attributes\[\{p\d+:String\}\], 1, \{p\d+:Int32\}\), unhex\(identity\(\{p\d+:String\}\)\)\)/,
    );

    // A folded key: a key it stands for, whose value could hold it.
    expect(statementWith("attributes.peers[].addr").query).toMatch(
      / AND arrayExists\(\(k, v\) -> match\(k, \{p\d+:String\}\) AND match\(substringUTF8\(v, 1, \{p\d+:Int32\}\), unhex\(identity\(\{p\d+:String\}\)\)\), mapKeys\(attributes\), mapValues\(attributes\)\)/,
    );

    // A span's events are JSON text there: read as they were.
    expect(statementWith("events.login.addr").query).not.toContain(
      "match(substringUTF8",
    );
  });

  test("the type's own patterns narrow a search, but not where the field's name says what it holds", () => {
    expect(
      getOccurrencePrefilter({
        dataTypeId: "ip-address",
        location: "body",
        options: options(),
      }),
    ).toBe(getDataTypePrefilter({ dataTypeId: "ip-address" }));
    // A cvv field's "123" counts by its shape: no pattern finds it.
    expect(
      getOccurrencePrefilter({
        dataTypeId: "card-verification-code",
        location: "attributes.card.cvv",
        options: options(),
      }),
    ).toBe(null);
    // A first name counts by the field's name alone.
    expect(
      getOccurrencePrefilter({
        dataTypeId: "person-name",
        location: "attributes.user.first_name",
        options: options(),
      }),
    ).toBe(null);

    const employee: ScanDetector | null = compileCustomDataType({
      dataTypeId: "custom:employee",
      pattern: "EMP-[0-9]{6}",
    });

    expect(
      getOccurrencePrefilter({
        dataTypeId: "custom:employee",
        location: "body",
        options: options({ customDetectors: [employee!] }),
      }),
    ).toBe("EMP\\x{2D}(?:[\\x{30}-\\x{39}]){6}");
  });

  test("each record carries its value at the location, cut around the data, every sensitive value masked", () => {
    const result: {
      occurrences: Array<DataSecurityFindingOccurrence>;
      recordsRead: number;
    } = readOccurrenceRows({
      plan: plan(DataStoreKind.TelemetryLogs, "body"),
      rows: [
        rowAt(1, {
          readSeverity: "Info",
          readBody: `Ping to ${IP} by ${EMAIL} took 120 ms`,
        }),
      ],
      location: "body",
      ownerId: SERVICE,
      caps: CAPS,
      maskIfFound: matcherFor("ip-address", "body"),
      excerptOf: buildOccurrenceExcerptReader({
        dataTypeId: "ip-address",
        location: "body",
        options: options(),
      }),
      max: MAX_OCCURRENCES,
    });

    expect(result.occurrences[0]!.excerpt).toEqual({
      parts: [
        { kind: DataSecurityOccurrenceExcerptPartKind.Text, text: "Ping to " },
        {
          kind: DataSecurityOccurrenceExcerptPartKind.Match,
          text: "81.***.***.***",
        },
        { kind: DataSecurityOccurrenceExcerptPartKind.Text, text: " by " },
        {
          kind: DataSecurityOccurrenceExcerptPartKind.Masked,
          text: MASKED_EMAIL,
        },
        {
          kind: DataSecurityOccurrenceExcerptPartKind.Text,
          text: " took 120 ms",
        },
      ],
      isCutAtStart: false,
      isCutAtEnd: false,
    });
    expect(JSON.stringify(result)).not.toContain(IP);
    expect(JSON.stringify(result)).not.toContain(EMAIL);
  });

  test("a span event's record names its event and key; a folded key's record its own key", () => {
    const event: DataSecurityFindingOccurrence = readOccurrenceRows({
      plan: plan(DataStoreKind.TelemetryTraces, "events.login.token"),
      rows: [
        rowAt(1, {
          readTraceId: "t",
          readSpanId: "s",
          readName: "login",
          readEvents: [["login", [["token", `"${GITHUB_TOKEN}"`]]]],
        }),
      ],
      location: "events.login.token",
      ownerId: SERVICE,
      caps: CAPS,
      maskIfFound: matcherFor("github-token", "events.login.token"),
      excerptOf: buildOccurrenceExcerptReader({
        dataTypeId: "github-token",
        location: "events.login.token",
        options: options(),
      }),
      max: MAX_OCCURRENCES,
    }).occurrences[0]!;

    expect(event.excerpt?.event).toBe("login");
    expect(event.excerpt?.field).toBe("token");

    const prompt: DataSecurityFindingOccurrence = readOccurrenceRows({
      plan: plan(
        DataStoreKind.TelemetryAiConversations,
        "gen_ai.prompt[].content",
      ),
      rows: [
        rowAt(1, {
          readAttributes: [["gen_ai.prompt.3.content", `Write to ${EMAIL}`]],
        }),
      ],
      location: "gen_ai.prompt[].content",
      ownerId: SERVICE,
      caps: CAPS,
      maskIfFound: matcherFor("email-address", "gen_ai.prompt[].content"),
      excerptOf: buildOccurrenceExcerptReader({
        dataTypeId: "email-address",
        location: "gen_ai.prompt[].content",
        options: options(),
      }),
      max: MAX_OCCURRENCES,
    }).occurrences[0]!;

    expect(prompt.excerpt?.field).toBe("gen_ai.prompt.3.content");
    expect(
      (prompt.excerpt?.parts || [])
        .map((part: DataSecurityOccurrenceExcerptPart): string => {
          return part.text;
        })
        .join(""),
    ).toBe(`Write to ${MASKED_EMAIL}`);
  });

  describe("the read", () => {
    let statements: Array<Statement> = [];
    let answers: Array<Array<JSONObject> | Error> = [];

    beforeEach(() => {
      statements = [];
      answers = [];
      jest
        .spyOn(AnalyticsDatabaseService.prototype, "executeQuery")
        .mockImplementation((async (statement: Statement): Promise<Results> => {
          statements.push(statement);

          const next: Array<JSONObject> | Error = answers.shift() || [];

          if (next instanceof Error) {
            throw next;
          }

          return {
            json: (): Promise<unknown> => {
              return Promise.resolve({ data: next });
            },
          } as unknown as Results;
        }) as never);
      jest.spyOn(logger, "warn").mockImplementation((): void => {});
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    async function findIn(data: {
      location?: string | undefined;
      dataTypeId?: string | undefined;
      sampleRecords?: Array<FindingSampleRecord> | undefined;
      lastSeenAt?: Date | undefined;
    }): Promise<DataSecurityFindingOccurrences> {
      const location: string = data.location || "body";

      return await findTelemetryFindingOccurrences({
        projectId: PROJECT_ID,
        plan: plan(DataStoreKind.TelemetryLogs, location),
        ownerId: SERVICE,
        location,
        dataTypeId: data.dataTypeId || "ip-address",
        options: options(),
        sampleRecords: data.sampleRecords,
        lastSeenAt: data.lastSeenAt,
        now: NOW,
      });
    }

    test("the records the last scan kept are read by their milliseconds, unnarrowed, and say so", async () => {
      const lastSeenAt: Date = new Date("2026-10-22T12:01:00.000Z");

      answers.push([
        {
          ownerId: SERVICE,
          recordTime: String(Date.parse(KEPT_FIRST.time)),
          readTraceId: KEPT_FIRST.traceId!,
          readSpanId: KEPT_FIRST.spanId!,
          readSeverity: "Info",
          readBody: `Ping to ${IP} succeeded`,
        },
      ]);

      const result: DataSecurityFindingOccurrences = await findIn({
        sampleRecords: [KEPT_FIRST],
        lastSeenAt,
      });

      expect(statements.length).toBe(1);
      expect(statements[0]!.query).toContain("AND ((time >= {");
      expect(statements[0]!.query).not.toContain("match(substringUTF8(body");
      expect(result.source).toBe(DataSecurityOccurrencesSource.SampledRecords);
      expect(result.lastSeenAt).toBe(lastSeenAt.toISOString());
      expect(result.since).toBe(KEPT_FIRST.time);
      expect(result.occurrences.length).toBe(1);
      expect(result.occurrences[0]!.traceId).toBe(KEPT_FIRST.traceId);
    });

    test("regression: a finding last seen twelve days ago is looked for when it was seen, not in the last week", async () => {
      const lastSeenAt: Date = new Date(NOW.getTime() - 12 * 86_400_000);

      answers.push([
        rowAt(12 * 24 * 60 + 20, {
          readSeverity: "Info",
          readBody: `Probe 34.120.7.19 responded in 98 ms`,
        }),
      ]);

      const result: DataSecurityFindingOccurrences = await findIn({
        lastSeenAt,
      });

      expect(String(parameterAfter(statements[0]!, WINDOW_START))).toMatch(
        /^2026-10-22 10:45:00/,
      );
      expect(String(parameterAfter(statements[0]!, WINDOW_END))).toMatch(
        /^2026-10-22 12:00:00/,
      );
      expect(result.source).toBe(DataSecurityOccurrencesSource.SampleWindow);
      expect(
        result.occurrences.map(
          (occurrence: DataSecurityFindingOccurrence): string => {
            return occurrence.maskedValue;
          },
        ),
      ).toEqual(["34.***.***.***"]);
    });

    test("regression: the search narrows by the type's patterns, so a busy service's newest lines do not crowd it out", async () => {
      await findIn({ lastSeenAt: new Date(NOW.getTime() - 86_400_000) });

      expect(statements[0]!.query).toContain(
        " AND match(substringUTF8(body, 1, {",
      );
      expect(parameterValues(statements[0]!)).toContain(
        getDataTypePrefilter({ dataTypeId: "ip-address" }),
      );
    });

    test("a narrowed search the database refuses is read again, as it always was", async () => {
      answers.push(new Error("Code: 427. DB::Exception: cannot compile re2"), [
        rowAt(1, { readBody: `Ping to ${IP}` }),
      ]);

      const result: DataSecurityFindingOccurrences = await findIn({
        lastSeenAt: new Date(NOW.getTime() - 3_600_000),
      });

      expect(statements.length).toBe(2);
      expect(statements[0]!.query).toContain("match(substringUTF8(body");
      expect(statements[1]!.query).not.toContain("match(substringUTF8(body");
      expect(result.occurrences.length).toBe(1);
      expect(logger.warn).toHaveBeenCalled();
    });

    test("a read that fails narrowed and again unnarrowed says so", async () => {
      answers.push(
        new Error("Timeout exceeded"),
        new Error("Timeout exceeded"),
      );

      await expect(
        findIn({ lastSeenAt: new Date(NOW.getTime() - 3_600_000) }),
      ).rejects.toEqual(
        new BadDataException(
          "Could not read these records just now. Try again in a minute.",
        ),
      );
      expect(statements.length).toBe(2);
    });

    test("a lookup of kept records that fails is not read again", async () => {
      answers.push(new Error("Timeout exceeded"));

      await expect(findIn({ sampleRecords: [KEPT_FIRST] })).rejects.toEqual(
        new BadDataException(
          "Could not read these records just now. Try again in a minute.",
        ),
      );
      expect(statements.length).toBe(1);
    });
  });
});

/*
 * A METRIC'S DATA POINTS (issue #9604).
 *
 * A metric finding's records are its data points: a series of the metric
 * at one moment. Every series of a metric is written in its export's
 * millisecond, so a kept point is looked up by its metric and millisecond
 * and narrowed by the type's patterns, each series is one record however
 * many of its points come back, and a metric's name is shown masked where
 * it holds data - and only a name that holds none opens the explorer.
 */
describe("a metric's data points", () => {
  const POINT_TIME: string = new Date(NOW.getTime() - 60_000).toISOString();

  function point(
    attributes: Array<[string, string]>,
    name: string,
  ): JSONObject {
    return rowAt(1, { readMetricName: name, readAttributes: attributes });
  }

  test("a metric's attribute is read by its key, and its name as its own text", () => {
    expect(
      planOccurrenceRead(
        DataStoreKind.TelemetryMetrics,
        "attributes.user.email",
      ),
    ).toEqual({
      source: TelemetrySampleSource.Metrics,
      read: { kind: "pairs", column: "attributes", key: "user.email" },
    });
    expect(
      planOccurrenceRead(
        DataStoreKind.TelemetryMetrics,
        "attributes.resource.client.ip",
      ),
    ).toEqual({
      source: TelemetrySampleSource.Metrics,
      read: { kind: "pairs", column: "attributes", key: "resource.client.ip" },
    });
    expect(planOccurrenceRead(DataStoreKind.TelemetryMetrics, "name")).toEqual({
      source: TelemetrySampleSource.Metrics,
      read: { kind: "text", column: "name" },
    });
    expect(
      planOccurrenceRead(DataStoreKind.TelemetryMetrics, "attributes."),
    ).toBeNull();
    expect(
      planOccurrenceRead(DataStoreKind.TelemetryMetrics, "body"),
    ).toBeNull();
  });

  test("read with the permissions of the metrics table", () => {
    expect(getOccurrenceModel(TelemetrySampleSource.Metrics)).toBe(Metric);
  });

  test("an attribute's statement names each point's metric once, and narrows kept points by the type's patterns", () => {
    const planned: OccurrencePlan = plan(
      DataStoreKind.TelemetryMetrics,
      "attributes.http.route",
    );
    const records: Array<FindingSampleRecord> = [
      { time: POINT_TIME, metricName: "http.calls" },
      { time: POINT_TIME },
    ];
    const statement: Statement = buildTelemetryOccurrenceStatement({
      projectId: PROJECT_ID,
      since: new Date(NOW.getTime() - 120_000),
      until: NOW,
      plan: planned,
      ownerId: SERVICE,
      limit: getOccurrenceReadLimit(planned, records),
      caps: CAPS,
      records,
      prefilter: getDataTypePrefilter({ dataTypeId: "email-address" }),
    });

    expect(statement.query).toContain("FROM oneuptime.MetricItemV3");
    expect(statement.query.match(/AS readMetricName/g)).toHaveLength(1);
    // A kept point with its metric: that metric's range; one without: the millisecond.
    expect(statement.query).toMatch(
      /AND \(\(name = \{p\d+:String\} AND time >= \{p\d+:DateTime64\(9\)\} AND time < \{p\d+:DateTime64\(9\)\}\) OR \(time >= /,
    );
    expect(parameterValues(statement)).toContain("http.calls");
    expect(statement.query).toContain("match(substringUTF8(attributes[");
    expect(statement.query).toContain("mapContains(attributes, {");
    expect(Number(parameterAfter(statement, LIMIT))).toBe(
      2 * SAMPLED_ROWS_PER_METRIC_RECORD,
    );
    expect(isKeptRecordReadNarrowed(planned)).toBe(true);
    expect(
      isKeptRecordReadNarrowed(plan(DataStoreKind.TelemetryLogs, "body")),
    ).toBe(false);
  });

  test("a name's statement reads the name as the location's text, once, narrowed", () => {
    const planned: OccurrencePlan = plan(
      DataStoreKind.TelemetryMetrics,
      "name",
    );
    const statement: Statement = buildTelemetryOccurrenceStatement({
      projectId: PROJECT_ID,
      since: new Date(NOW.getTime() - 120_000),
      until: NOW,
      plan: planned,
      ownerId: SERVICE,
      limit: getOccurrenceReadLimit(planned),
      caps: CAPS,
      prefilter: getDataTypePrefilter({ dataTypeId: "email-address" }),
    });

    expect(statement.query.match(/AS readMetricName/g)).toHaveLength(1);
    expect(statement.query).toContain("substringUTF8(name, 1, {");
    expect(statement.query).toContain("AND name != ''");
    expect(statement.query).toContain("match(substringUTF8(name, 1, {");
    expect(Number(parameterAfter(statement, LIMIT))).toBe(
      OCCURRENCE_RECORDS_PER_READ,
    );
  });

  test("each series is one record, of its metric, with its key and its masked value", () => {
    const found: {
      occurrences: Array<DataSecurityFindingOccurrence>;
      recordsRead: number;
    } = read({
      kind: DataStoreKind.TelemetryMetrics,
      location: "attributes.user.email",
      dataTypeId: "email-address",
      rows: [
        point([["user.email", EMAIL]], "user.logins"),
        // The same series again.
        point([["user.email", EMAIL]], "user.logins"),
        point([["user.email", "sam.lee@acme-corp.com"]], "user.logins"),
        // The same value under another metric is another series.
        point([["user.email", EMAIL]], "user.signups"),
      ],
    });

    expect(found.recordsRead).toBe(4);
    expect(
      found.occurrences.map(
        (occurrence: DataSecurityFindingOccurrence): unknown => {
          return [
            occurrence.recordKind,
            occurrence.serviceId,
            occurrence.name,
            occurrence.metricName,
            occurrence.maskedValue,
          ];
        },
      ),
    ).toEqual([
      [
        DataSecurityOccurrenceRecordKind.Metric,
        SERVICE,
        "user.logins",
        "user.logins",
        MASKED_EMAIL,
      ],
      [
        DataSecurityOccurrenceRecordKind.Metric,
        SERVICE,
        "user.logins",
        "user.logins",
        "s***@a********.com",
      ],
      [
        DataSecurityOccurrenceRecordKind.Metric,
        SERVICE,
        "user.signups",
        "user.signups",
        MASKED_EMAIL,
      ],
    ]);
  });

  test("a metric's name that holds data is shown masked, and never sent as a key", () => {
    const found: {
      occurrences: Array<DataSecurityFindingOccurrence>;
      recordsRead: number;
    } = read({
      kind: DataStoreKind.TelemetryMetrics,
      location: "name",
      dataTypeId: "email-address",
      rows: [
        point([["plan", "pro"]], `signups.${EMAIL}.count`),
        point([["plan", "free"]], `signups.${EMAIL}.count`),
      ],
    });

    expect(found.occurrences).toHaveLength(1);
    // The detector reads the dotted name as one email-shaped value: masked whole.
    expect(found.occurrences[0]!.name).toBe("s***@a********.count");
    expect(found.occurrences[0]!.metricName).toBeUndefined();
    expect(JSON.stringify(found)).not.toContain("jane.doe");

    // An attribute finding on a metric whose name holds data: masked there too.
    const attribute: {
      occurrences: Array<DataSecurityFindingOccurrence>;
      recordsRead: number;
    } = read({
      kind: DataStoreKind.TelemetryMetrics,
      location: "attributes.client.ip",
      dataTypeId: "ip-address",
      rows: [point([["client.ip", IP]], `logins/${EMAIL}`)],
    });

    expect(attribute.occurrences[0]!.name).toBe(`logins/${MASKED_EMAIL}`);
    expect(attribute.occurrences[0]!.metricName).toBeUndefined();
    expect(JSON.stringify(attribute)).not.toContain("jane.doe");
  });

  test("a metric's name with a project's own type in it is masked by its own detector", () => {
    const loyalty: ScanDetector = compileCustomDataType({
      dataTypeId: "custom:loyalty",
      pattern: "LOY-[0-9]{6}",
    })!;

    expect(
      buildMetricNameReader(options({ customDetectors: [loyalty] }))(
        "orders.LOY-123456.total",
      ).isKey,
    ).toBe(false);
    expect(buildMetricNameReader(options())("orders.total")).toEqual({
      text: "orders.total",
      isKey: true,
    });
  });

  test("end to end: a kept point's series come back masked, each once", async () => {
    const statements: Array<Statement> = [];

    jest
      .spyOn(AnalyticsDatabaseService.prototype, "executeQuery")
      .mockImplementation((async (statement: Statement): Promise<Results> => {
        statements.push(statement);

        return {
          json: (): Promise<unknown> => {
            return Promise.resolve({
              data: [
                point([["http.route", `/users/${EMAIL}`]], "http.calls"),
                point([["http.route", `/users/${EMAIL}`]], "http.calls"),
                point([["http.route", "/health"]], "http.calls"),
              ],
            });
          },
        } as unknown as Results;
      }) as never);

    const found: DataSecurityFindingOccurrences =
      await findTelemetryFindingOccurrences({
        projectId: PROJECT_ID,
        plan: plan(DataStoreKind.TelemetryMetrics, "attributes.http.route"),
        ownerId: SERVICE,
        location: "attributes.http.route",
        dataTypeId: "email-address",
        options: options(),
        sampleRecords: [{ time: POINT_TIME, metricName: "http.calls" }],
        lastSeenAt: NOW,
        now: NOW,
      });

    expect(statements).toHaveLength(1);
    expect(statements[0]!.query).toContain("match(substringUTF8(attributes[");
    expect(found.source).toBe(DataSecurityOccurrencesSource.SampledRecords);
    expect(found.occurrences).toHaveLength(1);
    expect(found.occurrences[0]!.excerpt?.field).toBe("http.route");
    expect(
      (found.occurrences[0]!.excerpt?.parts || [])
        .map((part: DataSecurityOccurrenceExcerptPart): string => {
          return part.text;
        })
        .join(""),
    ).toBe(`/users/${MASKED_EMAIL}`);
    expect(JSON.stringify(found)).not.toContain(EMAIL);
    jest.restoreAllMocks();
  });
});
