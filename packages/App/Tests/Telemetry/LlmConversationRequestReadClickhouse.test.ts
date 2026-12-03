import { createHash } from "crypto";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import Text from "Common/Types/Text";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Span from "Common/Models/AnalyticsModels/Span";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import {
  LLM_CONVERSATION_HINT_PADDING_MS,
  LlmConversationKeyKind,
  LlmConversationKeyUtil,
} from "Common/Types/Telemetry/LlmConversationApi";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * A request's calls are read by their trace id as stored (#12261),
 * against a real ClickHouse.
 *
 * A request (the AI calls of one trace that send no conversation id) was
 * read with lower(traceId) = the key's id. idx_trace_id cannot evaluate
 * lower(), so the read tested the trace id of every AI call in its window:
 * two days around the request, or 30 days without a hint. It now
 * compares traceId as stored. This suite shows on a real server that:
 * - for every request in the fixture, in the window the page asks for
 *   and in a 30-day one, and in the service scopes a reader can have,
 *   the new read answers exactly the rows the old one answered;
 * - the trace ids in the fixture are stored as trace ingest stores them
 *   (Text.convertOtlpIdToHex), from the hex and base64 forms ingest is
 *   sent;
 * - EXPLAIN shows idx_trace_id leaving out all but a few granules, where
 *   the old read used no trace id index at all.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Telemetry/LlmConversationRequestReadClickhouse.test.ts
 *
 * The App Test workflow provides the server; the guard at the bottom fails
 * the run there if it ever goes missing.
 * ------------------------------------------------------------------
 */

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

import SpanService from "Common/Server/Services/SpanService";
import LlmConversationService, {
  LlmConversationDetail,
  LlmConversationDetailQuery,
} from "Common/Server/Services/LlmConversationService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `llm_request_read_test_${process.pid}_${Date.now()}`;

const projectId: ObjectID = new ObjectID("8810000000000000000000a1");
const otherProjectId: ObjectID = new ObjectID("8810000000000000000000a2");
const aiServiceId: ObjectID = new ObjectID("8810000000000000000000b1");
const otherAiServiceId: ObjectID = new ObjectID("8810000000000000000000b2");
const appServiceId: ObjectID = new ObjectID("8810000000000000000000b3");

const MINUTE_MS: number = 60 * 1000;
const HOUR_MS: number = 60 * MINUTE_MS;
const DAY_MS: number = 24 * HOUR_MS;

// Three days of spans, one part a day; the request of interest is on the middle one.
const FIRST_DAY_MS: number = Date.UTC(2026, 10, 19);
const DAYS: number = 3;
// A span every 25 seconds, so a day holds 3,000.
const SPANS_A_DAY: number = 3000;
const SPAN_EVERY_MS: number = 25 * 1000;

const retentionDate: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
).substring(0, 10);

// A 32-character hex id, the same every run.
function hexId(label: string): string {
  return createHash("md5").update(label).digest("hex");
}

/*
 * The request this suite looks at most. Its calls are sent with the trace
 * id in each form trace ingest is sent: hex in capitals (OTLP/JSON from
 * some SDKs), hex in lower case, and base64 (OTLP/protobuf).
 */
const REQUEST: string = hexId("the request");
const REQUEST_AT_MS: number = FIRST_DAY_MS + DAY_MS + 12 * HOUR_MS + 100;
// A trace id no span has.
const NEVER_SENT: string = hexId("never sent");

interface SpanFixture {
  projectId?: ObjectID;
  serviceId: ObjectID;
  // The trace id as it was sent; ingest stores Text.convertOtlpIdToHex of it.
  sentTraceId: string;
  spanId: string;
  startMs: number;
  durationMs: number;
  isLlm: boolean;
  conversationId?: string;
  preview?: string;
}

function backgroundSpans(): Array<SpanFixture> {
  const spans: Array<SpanFixture> = [];

  for (let day: number = 0; day < DAYS; day++) {
    for (let index: number = 0; index < SPANS_A_DAY; index++) {
      const startMs: number =
        FIRST_DAY_MS + day * DAY_MS + index * SPAN_EVERY_MS;
      const isLlm: boolean = index % 4 === 0;

      if (isLlm) {
        // Three AI calls a trace; every other trace sends a conversation id.
        const trace: number = Math.floor(index / 12);

        spans.push({
          serviceId: aiServiceId,
          sentTraceId: hexId(`ai ${day} ${trace}`),
          spanId: hexId(`ai span ${day} ${index}`).substring(0, 16),
          startMs: startMs,
          durationMs: 800 + (index % 7) * 100,
          isLlm: true,
          ...(trace % 2 === 0 && { conversationId: `conv-${day}-${trace}` }),
          preview: `Question ${day}-${index}`,
        });
      } else {
        spans.push({
          serviceId: appServiceId,
          sentTraceId: hexId(`app ${day} ${Math.floor(index / 6)}`),
          spanId: hexId(`app span ${day} ${index}`).substring(0, 16),
          startMs: startMs,
          durationMs: 40,
          isLlm: false,
        });
      }
    }
  }

  return spans;
}

function requestSpans(): Array<SpanFixture> {
  const base64: string = Buffer.from(REQUEST, "hex").toString("base64");

  return [
    // Its three calls, each sent in another form.
    {
      serviceId: aiServiceId,
      sentTraceId: REQUEST.toUpperCase(),
      spanId: "r000000000000001",
      startMs: REQUEST_AT_MS,
      durationMs: 1200,
      isLlm: true,
      preview: "Summarize ticket 42",
    },
    {
      serviceId: aiServiceId,
      sentTraceId: base64,
      spanId: "r000000000000002",
      startMs: REQUEST_AT_MS + 1500,
      durationMs: 300,
      isLlm: true,
      preview: "And the next one?",
    },
    {
      serviceId: otherAiServiceId,
      sentTraceId: REQUEST,
      spanId: "r000000000000003",
      startMs: REQUEST_AT_MS + 5000,
      durationMs: 900,
      isLlm: true,
      preview: "From the other app",
    },
    // A call of the same trace that sends a conversation id: that conversation's.
    {
      serviceId: aiServiceId,
      sentTraceId: REQUEST,
      spanId: "r000000000000004",
      startMs: REQUEST_AT_MS + 2000,
      durationMs: 500,
      isLlm: true,
      conversationId: "conv-in-the-request-trace",
    },
    // A span of the trace that is not an AI call.
    {
      serviceId: appServiceId,
      sentTraceId: REQUEST,
      spanId: "r000000000000005",
      startMs: REQUEST_AT_MS + 3000,
      durationMs: 40,
      isLlm: false,
    },
    // The same trace id in another project.
    {
      projectId: otherProjectId,
      serviceId: aiServiceId,
      sentTraceId: REQUEST,
      spanId: "r000000000000006",
      startMs: REQUEST_AT_MS + 4000,
      durationMs: 700,
      isLlm: true,
    },
    // A call of the trace two days earlier: outside the page's window, inside 30 days.
    {
      serviceId: aiServiceId,
      sentTraceId: REQUEST,
      spanId: "r000000000000007",
      startMs: FIRST_DAY_MS + 30 * MINUTE_MS,
      durationMs: 600,
      isLlm: true,
      preview: "A day and a half before",
    },
  ];
}

function spanRow(fixture: SpanFixture): JSONObject {
  const start: Date = new Date(fixture.startMs);
  const end: Date = new Date(fixture.startMs + fixture.durationMs);

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: (fixture.projectId || projectId).toString(),
    primaryEntityId: fixture.serviceId.toString(),
    primaryEntityType: "Service",
    // As trace ingest stores a span: to the second, the exact times in the UnixNano columns.
    startTime: OneUptimeDate.toClickhouseDateTime(start),
    endTime: OneUptimeDate.toClickhouseDateTime(end),
    startTimeUnixNano: String(start.getTime() * 1000000),
    endTimeUnixNano: String(end.getTime() * 1000000),
    durationUnixNano: String(fixture.durationMs * 1000000),
    // As trace ingest stores the id it was sent (OtelTracesIngestService).
    traceId: Text.convertOtlpIdToHex(fixture.sentTraceId),
    spanId: fixture.spanId,
    parentSpanId: "",
    name: fixture.isLlm ? "chat gpt-4o" : "GET /api/items",
    kind: "SPAN_KIND_CLIENT",
    statusCode: 1,
    statusMessage: "",
    attributes: fixture.isLlm
      ? {
          "gen_ai.input.messages": JSON.stringify([
            { role: "user", content: fixture.preview || "" },
          ]),
          "gen_ai.output.messages": JSON.stringify([
            { role: "assistant", content: `An answer to ${fixture.spanId}` },
          ]),
        }
      : { "http.route": "/api/items" },
    attributeKeys: fixture.isLlm
      ? ["gen_ai.input.messages", "gen_ai.output.messages"]
      : ["http.route"],
    events: "[]",
    isLlmSpan: fixture.isLlm,
    llmSystem: fixture.isLlm ? "openai" : "",
    llmOperation: fixture.isLlm ? "chat" : "",
    llmRequestModel: fixture.isLlm ? "gpt-4o" : "",
    llmInputTokens: fixture.isLlm ? 120 : 0,
    llmOutputTokens: fixture.isLlm ? 40 : 0,
    llmTotalTokens: fixture.isLlm ? 160 : 0,
    llmCost: fixture.isLlm ? 0.002 : 0,
    llmConversationId: fixture.conversationId || "",
    llmUserEmail: fixture.isLlm ? "ada@example.com" : "",
    llmCallKind: fixture.isLlm ? "answer" : "",
    llmIssues: [],
    llmUserMessagePreview: fixture.preview || "",
    retentionDate: retentionDate,
  };
}

// The statement as it was before #12261: the same, comparing lower(traceId).
function beforeTheChange(query: LlmConversationDetailQuery): Statement {
  const statement: Statement =
    LlmConversationService.buildCallsStatement(query);
  const sql: string = statement.query;
  const old: string = sql.replace(
    / AND traceId = (\{p\d+:String\}) AND llmConversationId = ''/,
    " AND lower(traceId) = $1 AND llmConversationId = ''",
  );

  expect(old).not.toBe(sql);

  const params: Record<string, unknown> = statement.query_params;

  return {
    query: old,
    query_params: params,
  } as unknown as Statement;
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
): Promise<void> {
  const model: AnalyticsBaseModel = new Span();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: Span as unknown as { new (): AnalyticsBaseModel },
      database: clickhouse,
    });

  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  // Small granules, so a few thousand spans a day make enough for an index to leave out.
  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")}) SETTINGS index_granularity = 64`,
    query_params: columns.query_params,
  });
}

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
}

/*
 * What EXPLAIN says one read of the span table leaves out: the granules
 * its other conditions keep (before any skip index), and how many of
 * those idx_trace_id keeps, if the read uses it.
 */
interface SpanTableRead {
  granulesBeforeSkipIndexes: number;
  traceIdIndex: { initial: number; selected: number } | null;
}

function spanTableReads(plan: unknown, into: Array<SpanTableRead>): void {
  if (Array.isArray(plan)) {
    for (const item of plan) {
      spanTableReads(item, into);
    }

    return;
  }

  if (!plan || typeof plan !== "object") {
    return;
  }

  const node: JSONObject = plan as JSONObject;

  if (
    node["Node Type"] === "ReadFromMergeTree" &&
    String(node["Description"] || "").endsWith(new Span().tableName)
  ) {
    const indexes: Array<JSONObject> = (node["Indexes"] ||
      []) as Array<JSONObject>;
    const primaryKey: JSONObject | undefined = indexes.find(
      (index: JSONObject): boolean => {
        return index["Type"] === "PrimaryKey";
      },
    );
    const traceIdIndex: JSONObject | undefined = indexes.find(
      (index: JSONObject): boolean => {
        return index["Type"] === "Skip" && index["Name"] === "idx_trace_id";
      },
    );

    into.push({
      granulesBeforeSkipIndexes: Number(primaryKey?.["Selected Granules"]),
      traceIdIndex: traceIdIndex
        ? {
            initial: Number(traceIdIndex["Initial Granules"]),
            selected: Number(traceIdIndex["Selected Granules"]),
          }
        : null,
    });
  }

  for (const value of Object.values(node)) {
    spanTableReads(value, into);
  }
}

// The page's window for a request first seen at a time: a day either side.
function pageWindow(atMs: number): { startTime: Date; endTime: Date } {
  return {
    startTime: new Date(atMs - LLM_CONVERSATION_HINT_PADDING_MS),
    endTime: new Date(atMs + LLM_CONVERSATION_HINT_PADDING_MS),
  };
}

// Thirty days that hold the whole fixture, as a read with no hint asks for.
const THIRTY_DAYS: { startTime: Date; endTime: Date } = {
  startTime: new Date(FIRST_DAY_MS + DAYS * DAY_MS - 30 * DAY_MS),
  endTime: new Date(FIRST_DAY_MS + DAYS * DAY_MS),
};

integration("A request's calls are read by their trace id as stored", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: ServiceConnection | undefined;
  const background: Array<SpanFixture> = backgroundSpans();

  async function rows(statement: Statement): Promise<Array<JSONObject>> {
    const result: { json: () => Promise<unknown> } = (await client.query({
      query: statement.query,
      query_params: statement.query_params,
      format: "JSONEachRow",
    })) as never;

    return (await result.json()) as Array<JSONObject>;
  }

  async function explain(statement: Statement): Promise<Array<SpanTableRead>> {
    const result: { json: () => Promise<unknown> } = (await client.query({
      query: `EXPLAIN json = 1, indexes = 1 ${statement.query}`,
      query_params: statement.query_params,
      format: "JSONEachRow",
    })) as never;
    const plans: Array<{ explain: string }> = (await result.json()) as Array<{
      explain: string;
    }>;
    const reads: Array<SpanTableRead> = [];

    for (const plan of plans) {
      spanTableReads(JSON.parse(plan.explain), reads);
    }

    return reads;
  }

  function requestQuery(
    traceId: string,
    window: { startTime: Date; endTime: Date },
    scope: {
      serviceIds?: Array<ObjectID>;
      excludedServiceIds?: Array<ObjectID>;
    } = {},
  ): LlmConversationDetailQuery {
    return {
      projectId: projectId,
      key: { kind: LlmConversationKeyKind.Request, value: traceId },
      startTime: window.startTime,
      endTime: window.endTime,
      logScope: null,
      ...scope,
    };
  }

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 120000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    await createTable(client, clickhouse);

    original = {
      database: SpanService.database,
      databaseClient: SpanService.databaseClient,
    };
    SpanService.database = clickhouse;
    SpanService.databaseClient = client;

    // One insert: one part a day.
    await client.insert({
      table: `${database}.${new Span().tableName}`,
      values: [...background, ...requestSpans()].map(spanRow),
      format: "JSONEachRow",
    });
  });

  afterAll(async (): Promise<void> => {
    if (original) {
      Object.assign(SpanService, original);
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  test("the fixture: three days of spans, a part a day, every trace id stored lower-case", async () => {
    const answer: Array<JSONObject> = await rows({
      query: `SELECT count() AS spans, countIf(isLlmSpan) AS calls, uniqExact(toDate(startTime)) AS days, countIf(traceId != lower(traceId)) AS notLowerCase, uniqExact(_part) AS parts FROM ${database}.${new Span().tableName}`,
      query_params: {},
    } as unknown as Statement);

    const isCall: (fixture: SpanFixture) => boolean = (
      fixture: SpanFixture,
    ): boolean => {
      return fixture.isLlm;
    };

    expect(answer[0]).toEqual({
      spans: DAYS * SPANS_A_DAY + requestSpans().length,
      calls:
        background.filter(isCall).length + requestSpans().filter(isCall).length,
      days: DAYS,
      notLowerCase: 0,
      parts: DAYS,
    });
  });

  test("the request's key, as the list reads it, holds the id every form of it was stored as", async () => {
    const stored: Array<string> = requestSpans().map(
      (fixture: SpanFixture): string => {
        return Text.convertOtlpIdToHex(fixture.sentTraceId);
      },
    );

    expect(new Set(stored)).toEqual(new Set([REQUEST]));
    expect(LlmConversationKeyUtil.decode(`t:${REQUEST.toUpperCase()}`)).toEqual(
      { kind: LlmConversationKeyKind.Request, value: REQUEST },
    );
  });

  test("the request reads its own calls: every form it was sent in, its other app's, none of another project, conversation or span", async () => {
    const detail: LlmConversationDetail =
      await LlmConversationService.getConversation(
        requestQuery(REQUEST, pageWindow(REQUEST_AT_MS)),
      );

    expect(detail.transcript.callCount).toBe(3);
    expect(detail.truncated).toBe(false);

    const answered: Array<JSONObject> = await rows(
      LlmConversationService.buildCallsStatement(
        requestQuery(REQUEST, pageWindow(REQUEST_AT_MS)),
      ),
    );

    expect(
      answered.map((row: JSONObject): unknown => {
        return row["spanId"];
      }),
    ).toEqual(["r000000000000001", "r000000000000002", "r000000000000003"]);
  });

  test("over 30 days it also reads the call from a day and a half before", async () => {
    const answered: Array<JSONObject> = await rows(
      LlmConversationService.buildCallsStatement(
        requestQuery(REQUEST, THIRTY_DAYS),
      ),
    );

    expect(
      answered.map((row: JSONObject): unknown => {
        return row["spanId"];
      }),
    ).toEqual([
      "r000000000000007",
      "r000000000000001",
      "r000000000000002",
      "r000000000000003",
    ]);
  });

  /*
   * Every request in the fixture, and ids that are no request here: the
   * traces of conversations, of spans that are no AI call, and an id never
   * sent.
   */
  function keysToOpen(): Array<{ traceId: string; firstSeenMs: number }> {
    const firstSeen: Map<string, number> = new Map();

    for (const fixture of [...background, ...requestSpans()]) {
      const traceId: string = Text.convertOtlpIdToHex(fixture.sentTraceId);

      if (!firstSeen.has(traceId)) {
        firstSeen.set(traceId, fixture.startMs);
      }
    }

    firstSeen.set(NEVER_SENT, REQUEST_AT_MS);

    return [...firstSeen.entries()].map(
      ([traceId, firstSeenMs]: [string, number]) => {
        return { traceId, firstSeenMs };
      },
    );
  }

  test("every request answers the rows it answered with lower(traceId), in the page's window", async () => {
    const keys: Array<{ traceId: string; firstSeenMs: number }> = keysToOpen();
    let withCalls: number = 0;
    let without: number = 0;

    // The page's window for each, and the ids are many: a fifth of the app's traces is plenty.
    for (const [position, key] of keys.entries()) {
      if (key.traceId !== REQUEST && position % 5 !== 0) {
        continue;
      }

      const query: LlmConversationDetailQuery = requestQuery(
        key.traceId,
        pageWindow(key.firstSeenMs),
      );
      const before: Array<JSONObject> = await rows(beforeTheChange(query));
      const after: Array<JSONObject> = await rows(
        LlmConversationService.buildCallsStatement(query),
      );

      expect(after).toEqual(before);

      if (after.length > 0) {
        withCalls++;
      } else {
        without++;
      }
    }

    // Both requests with calls and ids that are none were opened.
    expect(withCalls).toBeGreaterThan(50);
    expect(without).toBeGreaterThan(50);
  });

  test("requests, and ids that are none, answer the same over 30 days, in each scope a reader can have", async () => {
    const scopes: Array<{
      serviceIds?: Array<ObjectID>;
      excludedServiceIds?: Array<ObjectID>;
    }> = [
      {},
      { serviceIds: [aiServiceId] },
      { serviceIds: [otherAiServiceId] },
      { excludedServiceIds: [aiServiceId] },
      {
        serviceIds: [aiServiceId, otherAiServiceId],
        excludedServiceIds: [appServiceId],
      },
    ];
    const requests: Array<string> = [
      REQUEST,
      ...keysToOpen()
        .map((key: { traceId: string }): string => {
          return key.traceId;
        })
        .filter((traceId: string, position: number): boolean => {
          return traceId !== REQUEST && position % 37 === 0;
        }),
    ];
    let compared: number = 0;

    for (const traceId of requests) {
      for (const scope of scopes) {
        const query: LlmConversationDetailQuery = requestQuery(
          traceId,
          THIRTY_DAYS,
          scope,
        );

        expect(
          await rows(LlmConversationService.buildCallsStatement(query)),
        ).toEqual(await rows(beforeTheChange(query)));
        compared++;
      }
    }

    expect(compared).toBeGreaterThan(5 * 10);
  });

  test("idx_trace_id leaves out all but a few granules, where lower(traceId) left the index unused", async () => {
    for (const window of [pageWindow(REQUEST_AT_MS), THIRTY_DAYS]) {
      const query: LlmConversationDetailQuery = requestQuery(REQUEST, window);
      const before: Array<SpanTableRead> = await explain(
        beforeTheChange(query),
      );
      const after: Array<SpanTableRead> = await explain(
        LlmConversationService.buildCallsStatement(query),
      );

      expect(before).toHaveLength(1);
      expect(after).toHaveLength(1);

      // Before: no trace id index, so every granule the window keeps was read.
      expect(before[0]!.traceIdIndex).toBeNull();
      expect(before[0]!.granulesBeforeSkipIndexes).toBeGreaterThan(80);

      // After: the index tests those granules and keeps a handful.
      expect(after[0]!.granulesBeforeSkipIndexes).toBe(
        before[0]!.granulesBeforeSkipIndexes,
      );
      expect(after[0]!.traceIdIndex).not.toBeNull();
      expect(after[0]!.traceIdIndex!.selected).toBeGreaterThan(0);
      expect(after[0]!.traceIdIndex!.selected * 10).toBeLessThan(
        before[0]!.granulesBeforeSkipIndexes,
      );
    }
  });
});

// ------------------------------------------------------------------

describe("ClickHouse availability guard", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["CI"] && !endpoint) {
      throw new Error(
        "TEST_CLICKHOUSE_URL is not set under CI: the request read suite above did not run. The App Test workflow starts a ClickHouse service for it; make sure it still does.",
      );
    }
  });
});
