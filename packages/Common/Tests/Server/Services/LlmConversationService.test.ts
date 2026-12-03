import { describe, expect, test } from "@jest/globals";
import LlmConversationService, {
  LlmAnswerCountQuery,
  LlmConversationDetailQuery,
  LlmConversationListQuery,
} from "../../../Server/Services/LlmConversationService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import ObjectID from "../../../Types/ObjectID";
import { JSONObject } from "../../../Types/JSON";
import {
  LLM_CONVERSATION_MAX_CALLS,
  LlmConversationKey,
  LlmConversationKeyKind,
  LlmConversationKeyUtil,
  LlmConversationListItem,
  LlmConversationSort,
  LlmConversationSummary,
} from "../../../Types/Telemetry/LlmConversationApi";
import Text from "../../../Types/Text";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import { LlmAnswerIssue } from "../../../Types/Telemetry/LlmAnswerIssue";
import { LlmCallKind } from "../../../Types/Telemetry/LlmCallKind";
import { LLM_USAGE_HIDDEN_GROUP_KEY } from "../../../Types/Telemetry/LlmUsageApi";
import { buildLlmPersonSql } from "../../../Server/Utils/Telemetry/LlmCallIdentitySql";
import { SCRUB_HASH_TOKEN_SQL_PATTERN } from "../../../Server/Utils/Telemetry/ScrubPlaceholderSql";
import { LlmConversationCall } from "../../../Utils/Telemetry/LlmConversationTranscript";

/*
 * The SQL the conversation reads send, without a server. The ClickHouse
 * suite in App/Tests/Telemetry/LlmConversationsClickhouse.test.ts runs the
 * same statements against a real server; these pin the rules a reader of the
 * SQL would otherwise have to re-derive: the scope is a WHERE (never a
 * HAVING), what a person typed never reaches the SQL text, and a read cut
 * short throws instead of answering an empty body.
 */

const PROJECT: ObjectID = new ObjectID("9900000000000000000000a1");
const SERVICE_A: ObjectID = new ObjectID("9900000000000000000000b1");
const SERVICE_B: ObjectID = new ObjectID("9900000000000000000000b2");

function listQuery(
  overrides: Partial<LlmConversationListQuery> = {},
): LlmConversationListQuery {
  return {
    projectId: PROJECT,
    startTime: new Date("2026-10-10T08:00:00.000Z"),
    endTime: new Date("2026-10-10T09:00:00.000Z"),
    sort: LlmConversationSort.Newest,
    limit: 25,
    skip: 0,
    includeSummary: true,
    ...overrides,
  };
}

function detailQuery(
  overrides: Partial<LlmConversationDetailQuery> = {},
): LlmConversationDetailQuery {
  return {
    projectId: PROJECT,
    key: { kind: LlmConversationKeyKind.Conversation, value: "conv-1" },
    startTime: new Date("2026-10-09T08:00:00.000Z"),
    endTime: new Date("2026-10-11T09:00:00.000Z"),
    logScope: null,
    ...overrides,
  };
}

function paramValues(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params);
}

// A statement's text with its parameters' numbers left out: each statement numbers its own.
function withoutParameterNumbers(sql: string): string {
  return sql.replace(/\{p\d+:String\}/g, "{p}");
}

describe("the list statement", () => {
  const statement: Statement = LlmConversationService.buildListStatement(
    listQuery({
      serviceIds: [SERVICE_A],
      excludedServiceIds: [SERVICE_B],
      model: "gpt-4o",
      person: "ada",
      search: "refund'; DROP TABLE x; --",
      issue: LlmAnswerIssue.Refused,
    }),
  );
  const sql: string = statement.query;

  test("reads AI calls of the project, in the window, still retained", () => {
    expect(sql).toContain("FROM SpanItemV3 WHERE projectId = ");
    expect(sql).toContain("AND isLlmSpan = 1");
    expect(sql).toContain("AND startTime >= ");
    expect(sql).toContain("AND startTime <= ");
    expect(sql).toContain("AND retentionDate >= now()");
    expect(paramValues(statement)).toContain(PROJECT.toString());
  });

  test("the service scope is a WHERE, before the grouping", () => {
    const where: string = sql.slice(0, sql.indexOf(" GROUP BY "));

    expect(where).toContain("AND primaryEntityId IN (");
    expect(where).toContain("AND primaryEntityId NOT IN (");
    expect(paramValues(statement)).toContainEqual([SERVICE_A.toString()]);
    expect(paramValues(statement)).toContainEqual([SERVICE_B.toString()]);
  });

  test("calls group by conversation id, or by trace", () => {
    expect(sql).toContain(
      "if(llmConversationId != '', concat('c:', llmConversationId), concat('t:', lower(traceId))) AS conversationKey",
    );
    expect(sql).toContain("GROUP BY conversationKey");
  });

  /*
   * Ingest stores startTime and endTime to the whole second: a
   * conversation's start, end, first trace and title read the exact
   * columns. The window still filters on startTime (the sort key).
   */
  test("start, end, first trace and title come from the exact call times", () => {
    expect(sql).toContain("argMin(traceId, startTimeUnixNano) AS firstTraceId");
    expect(sql).toContain(
      "intDiv(min(startTimeUnixNano), 1000000) AS startedAtMs",
    );
    expect(sql).toContain("intDiv(max(endTimeUnixNano), 1000000) AS endedAtMs");
    expect(sql).toContain(
      "argMinIf(llmUserMessagePreview, startTimeUnixNano, llmUserMessagePreview != '') AS title",
    );
    expect(sql).not.toContain("toUnixTimestamp64Milli(");
  });

  test("conversation filters are HAVING clauses, after the grouping", () => {
    const having: string = sql.slice(sql.indexOf(" HAVING "));

    expect(sql.indexOf(" HAVING ")).toBeGreaterThan(sql.indexOf(" GROUP BY "));
    expect(having).toContain("countIf(llmRequestModel = ");
    expect(having).toContain("countIf(llmUserEmail ILIKE ");
    expect(having).toContain("countIf(llmUserMessagePreview ILIKE ");
    expect(having).toContain("OR conversationKey ILIKE ");
    expect(having).toContain("countIf(has(llmIssues, 'refused')) > 0");
  });

  /*
   * Who took part is read past what a scrub rule left, with the one
   * expression the Usage tab groups its spend by (#10631): an email a rule
   * hid falls back to the id, a call whose every name was hidden is the
   * hidden key - once, however many there were - and never "[REDACTED]", a
   * mask or a token as somebody.
   */
  test("each call's person is read as the Usage tab reads it, past what a scrub rule left", () => {
    const person: string = withoutParameterNumbers(buildLlmPersonSql().query);

    expect(withoutParameterNumbers(sql)).toContain(
      `groupUniqArrayIf(5)(llmRequestModel, llmRequestModel != '') AS models, groupUniqArrayIf(5)(${person}, ${person} != '') AS people, groupUniqArray(5)(primaryEntityId) AS serviceIds, `,
    );
    expect(sql).not.toContain(
      "if(llmUserEmail != '', llmUserEmail, llmUserId)",
    );
    expect(paramValues(statement)).toEqual(
      expect.arrayContaining([
        "[REDACTED]",
        "***",
        SCRUB_HASH_TOKEN_SQL_PATTERN,
        LLM_USAGE_HIDDEN_GROUP_KEY,
      ]),
    );
  });

  test("the summary reads no person: a conversation's figures never depend on who it was with", () => {
    expect(
      LlmConversationService.buildSummaryStatement(listQuery()).query,
    ).not.toContain("llmUserEmail");
  });

  // The person filter and the search still match what was stored, a hidden id's text included.
  test("the person filter and the search read the stored email and id, as before", () => {
    const having: string = withoutParameterNumbers(
      sql.slice(sql.indexOf(" HAVING ")),
    );

    expect(having).toContain(
      "countIf(llmUserEmail ILIKE {p} OR llmUserId ILIKE {p}) > 0",
    );
    expect(having).toContain(
      "(countIf(llmUserMessagePreview ILIKE {p} OR llmUserEmail ILIKE {p} OR llmUserId ILIKE {p} OR llmRequestModel ILIKE {p} OR llmAgentName ILIKE {p}) > 0 OR conversationKey ILIKE {p})",
    );
  });

  test("what a person typed is a parameter, never SQL", () => {
    expect(sql).not.toContain("DROP TABLE");
    expect(sql).not.toContain("ada");
    expect(sql).not.toContain("gpt-4o");
    expect(paramValues(statement)).toContain("%refund'; DROP TABLE x; --%");
    expect(paramValues(statement)).toContain("%ada%");
    expect(paramValues(statement)).toContain("gpt-4o");
  });

  test("% and _ in a search are matched literally", () => {
    const literal: Statement = LlmConversationService.buildListStatement(
      listQuery({ search: "100%_off" }),
    );

    expect(paramValues(literal)).toContain("%100\\%\\_off%");
  });

  test("one row more than the page is read, to know there is a next page", () => {
    const paged: Statement = LlmConversationService.buildListStatement(
      listQuery({ limit: 10, skip: 30 }),
    );

    expect(paged.query).toContain("LIMIT ");
    expect(paged.query).toContain(" OFFSET ");
    expect(paramValues(paged)).toContain(11);
    expect(paramValues(paged)).toContain(30);
  });

  test("a read cut short throws, it never answers an empty body", () => {
    expect(sql).toContain("max_execution_time = 45");
    expect(sql).toContain("timeout_overflow_mode = 'throw'");
    expect(sql).not.toContain("'break'");
  });

  test("no filters means no HAVING at all", () => {
    expect(
      LlmConversationService.buildListStatement(listQuery()).query,
    ).not.toContain(" HAVING ");
  });

  /*
   * An agent run's or a wrapper span's repeat of what its calls report is
   * left out (LlmCountedCallsSql), as the Usage tab and the transcript
   * count them: a conversation run by an agent framework that records the
   * run's totals no longer reads as twice its cost.
   */
  test("each model call's cost and tokens count once", () => {
    expect(sql).toContain(
      "sum(if((cityHash64(traceId, spanId, 'c') IN (SELECT cityHash64(traceId, ifNull(parentSpanId, ''), arrayJoin(",
    );
    expect(sql).toContain(
      ", 0, llmCost)) AS costUsd, sum(if((cityHash64(traceId, spanId, 't') IN (",
    );
    expect(sql).toContain(
      ", 0, llmInputTokens)) AS inputTokens, sum(if((cityHash64(traceId, spanId, 't') IN (",
    );
    expect(sql).toContain(", 0, llmOutputTokens)) AS outputTokens, ");
    expect(sql).not.toContain("sum(llmCost)");
    expect(sql).not.toContain("sum(llmInputTokens)");
    expect(sql).not.toContain("sum(llmOutputTokens)");
  });

  /*
   * The calls inside a wrapper are read with the caller's scope, never the
   * conversation's filters: a filter on a model keeps the conversations
   * that used it, and their calls of other models still cover their
   * wrappers.
   */
  test("the calls inside a wrapper are read with the caller's scope alone", () => {
    // The outer WHERE, and three figures' sets of four reads each.
    expect(sql.split("AND primaryEntityId IN (").length - 1).toBe(13);
    expect(sql.split("AND primaryEntityId NOT IN (").length - 1).toBe(13);
    // The conversation filters are in the HAVING alone.
    const having: string = sql.slice(sql.indexOf(" HAVING "));

    for (const filter of ["llmRequestModel = ", "llmUserEmail ILIKE "]) {
      expect(having).toContain(filter);
      expect(sql.split(filter).length).toBe(having.split(filter).length);
    }
  });

  test("'any' issue keeps every conversation with a problem, by status too", () => {
    const anyIssue: string = LlmConversationService.buildListStatement(
      listQuery({ issue: "any" }),
    ).query;

    expect(anyIssue).toContain(
      "countIf((statusCode = 2 OR notEmpty(llmIssues))) > 0",
    );
  });

  test("'failed' counts calls from before llmIssues by their status", () => {
    const failed: string = LlmConversationService.buildListStatement(
      listQuery({ issue: LlmAnswerIssue.Failed }),
    ).query;

    expect(failed).toContain(
      "countIf((statusCode = 2 OR has(llmIssues, 'failed'))) > 0",
    );
  });

  test.each([
    [LlmConversationSort.Newest, "startedAtMs DESC, conversationKey ASC"],
    [LlmConversationSort.Oldest, "startedAtMs ASC, conversationKey ASC"],
    [
      LlmConversationSort.MostExpensive,
      "costUsd DESC, startedAtMs DESC, conversationKey ASC",
    ],
    [
      LlmConversationSort.Slowest,
      "slowestAnswerNano DESC, startedAtMs DESC, conversationKey ASC",
    ],
    [
      LlmConversationSort.MostCalls,
      "callCount DESC, startedAtMs DESC, conversationKey ASC",
    ],
  ])(
    "sort %s orders by %s, with a stable tie-break",
    (sort: LlmConversationSort, order: string) => {
      expect(
        LlmConversationService.buildListStatement(listQuery({ sort })).query,
      ).toContain(`ORDER BY ${order}`);
    },
  );
});

describe("the summary statement", () => {
  const sql: string = LlmConversationService.buildSummaryStatement(
    listQuery({ issue: LlmAnswerIssue.Refused, model: "gpt-4o" }),
  ).query;

  test("counts over the same conversations, with the issue chip left out", () => {
    expect(sql).toContain("countIf(llmRequestModel = ");
    expect(sql).not.toContain("countIf(has(llmIssues, 'refused')) > 0");
  });

  test("answer latency merges per-conversation quantile states", () => {
    expect(sql).toContain("quantilesStateIf(0.5, 0.95)(durationUnixNano, ");
    expect(sql).toContain(
      "quantilesMerge(0.5, 0.95)(inner_answerLatencyState)",
    );
  });

  test("an outer aggregate never shares its alias with the inner column it reads", () => {
    expect(sql).toContain("sum(inner_callCount) AS callCount");
    expect(sql).not.toMatch(/sum\(callCount\) AS callCount/);
  });

  test("each model call's cost and tokens count once, as in the list", () => {
    expect(sql).toContain(", 0, llmCost)) AS inner_costUsd, ");
    expect(sql).toContain(", 0, llmInputTokens)) AS inner_inputTokens, ");
    expect(sql).toContain(", 0, llmOutputTokens)) AS inner_outputTokens, ");
    expect(sql).not.toContain("sum(llmCost)");
  });
});

describe("the calls statement (one conversation)", () => {
  test("a conversation reads by its id", () => {
    const statement: Statement =
      LlmConversationService.buildCallsStatement(detailQuery());

    expect(statement.query).toContain("AND llmConversationId = ");
    expect(paramValues(statement)).toContain("conv-1");
    expect(statement.query).toContain("ORDER BY startTimeUnixNano ASC");
    expect(paramValues(statement)).toContain(LLM_CONVERSATION_MAX_CALLS + 1);
    expect(statement.query).toContain("attributes, events");
  });

  test("a request reads its trace's calls that carry no conversation id", () => {
    const statement: Statement = LlmConversationService.buildCallsStatement(
      detailQuery({
        key: {
          kind: LlmConversationKeyKind.Request,
          value: "0af7651916cd43dd8448eb211c80319c",
        },
      }),
    );

    expect(statement.query).toContain(
      "AND traceId = {p3:String} AND llmConversationId = ''",
    );
    expect(statement.query_params["p3"]).toBe(
      "0af7651916cd43dd8448eb211c80319c",
    );
  });

  /*
   * #12261: lower(traceId) hid the column from idx_trace_id, so a request
   * read the trace id of every AI call in its window, up to 30 days.
   */
  test("a request compares its trace id as stored, so idx_trace_id can skip granules", () => {
    const statement: Statement = LlmConversationService.buildCallsStatement(
      detailQuery({
        key: {
          kind: LlmConversationKeyKind.Request,
          value: "0af7651916cd43dd8448eb211c80319c",
        },
      }),
    );
    const where: string = statement.query.slice(
      statement.query.indexOf(" WHERE "),
      statement.query.indexOf(" ORDER BY "),
    );

    expect(where).not.toMatch(/lower\s*\(/i);
    expect(where).not.toMatch(/upper\s*\(/i);
    expect(where.match(/\btraceId\b/g)).toEqual(["traceId"]);
  });

  test("a request's statement is otherwise the one it was", () => {
    const statement: Statement = LlmConversationService.buildCallsStatement(
      detailQuery({
        key: {
          kind: LlmConversationKeyKind.Request,
          value: "0af7651916cd43dd8448eb211c80319c",
        },
        serviceIds: [SERVICE_A],
        excludedServiceIds: [SERVICE_B],
      }),
    );

    const sql: string = statement.query.replace(/\{p\d+:[^}]+\}/g, "{p}");

    expect(sql.slice(0, sql.indexOf(" SETTINGS "))).toBe(
      "SELECT spanId, traceId, parentSpanId, name, " +
        "intDiv(startTimeUnixNano, 1000000) AS startMs, " +
        "intDiv(endTimeUnixNano, 1000000) AS endMs, " +
        "statusCode, statusMessage, llmCallKind, llmOperation, " +
        "llmRequestModel, llmResponseModel, llmSystem, llmAgentName, llmToolName, " +
        "llmInputTokens, llmOutputTokens, llmCost, llmIssues, " +
        "llmUserEmail, llmUserId, primaryEntityId, attributes, events " +
        "FROM SpanItemV3 WHERE projectId = {p} AND isLlmSpan = 1 " +
        "AND startTime >= {p} AND startTime <= {p} AND retentionDate >= now()" +
        " AND primaryEntityId IN ({p}) AND primaryEntityId NOT IN ({p})" +
        " AND traceId = {p} AND llmConversationId = ''" +
        " ORDER BY startTimeUnixNano ASC LIMIT {p}",
    );
    expect(sql).toContain(" SETTINGS max_execution_time = 45, ");
  });

  test("a conversation's statement compares no trace id", () => {
    const statement: Statement =
      LlmConversationService.buildCallsStatement(detailQuery());
    const where: string = statement.query.slice(
      statement.query.indexOf(" WHERE "),
      statement.query.indexOf(" ORDER BY "),
    );

    expect(where).not.toMatch(/\btraceId\b/);
    expect(where).toContain("AND llmConversationId = {p");
  });

  /*
   * Why comparing as stored reads the same calls lower(traceId) read: no
   * trace id ingest stores is upper-case where a request key could find
   * it. Trace ingest stores the id it was sent through
   * Text.convertOtlpIdToHex, and a request key holds 32 lower-case hex
   * characters (decode admits no other).
   */
  describe("no stored trace id differs from its lower case where a request key could find it", () => {
    function keyFinding(stored: string): LlmConversationKey | null {
      return LlmConversationKeyUtil.decode(`t:${stored.toLowerCase()}`);
    }

    test("an id sent as hex, in any case, is stored lower-case", () => {
      for (const sent of [
        "0AF7651916CD43DD8448EB211C80319C",
        "0aF7651916Cd43dD8448eB211c80319C",
        "0af7651916cd43dd8448eb211c80319c",
      ]) {
        const stored: string = Text.convertOtlpIdToHex(sent);

        expect(stored).toBe("0af7651916cd43dd8448eb211c80319c");
        expect(keyFinding(stored)?.value).toBe(stored);
      }
    });

    test("an id sent as base64 (OTLP/protobuf) is stored as lower-case hex", () => {
      const sent: string = Buffer.from(
        "0af7651916cd43dd8448eb211c80319c",
        "hex",
      ).toString("base64");
      const stored: string = Text.convertOtlpIdToHex(sent);

      expect(stored).toBe("0af7651916cd43dd8448eb211c80319c");
      expect(keyFinding(stored)?.value).toBe(stored);
    });

    test("an id that is neither is stored as sent, and no request key finds it", () => {
      for (const sent of [
        "not-a-trace-id",
        "0AF7651916CD43DD8448EB211C80319C-",
        "0AF7651916CD43DD8448EB211C80319G",
        "0AF7651916CD43DD 8448EB211C80319C",
      ]) {
        const stored: string = Text.convertOtlpIdToHex(sent);

        expect(keyFinding(stored)).toBeNull();
      }
    });

    test("of 20,000 ids drawn in every form ingest is sent, none a key finds is stored other than lower-case", () => {
      const random: SeededRandom = seededRandom(12261);
      const alphabets: Array<string> = [
        "0123456789abcdef",
        "0123456789ABCDEF",
        "0123456789abcdefABCDEF",
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_=",
        "0123456789abcdefABCDEFxyzXYZ-=. ",
      ];
      const lengths: Array<number> = [0, 8, 12, 16, 22, 24, 31, 32, 33, 44, 48];
      let found: number = 0;

      for (let draw: number = 0; draw < 20000; draw++) {
        const alphabet: string = alphabets[random(alphabets.length)]!;
        const length: number = lengths[random(lengths.length)]!;
        let sent: string = "";

        for (let place: number = 0; place < length; place++) {
          sent += alphabet[random(alphabet.length)];
        }

        // Every fourth id is a 16-byte trace id in OTLP/protobuf's base64.
        if (draw % 4 === 0) {
          const bytes: Buffer = Buffer.alloc(16);

          for (let place: number = 0; place < 16; place++) {
            bytes[place] = random(256);
          }

          sent = bytes.toString("base64");
        }

        const stored: string = Text.convertOtlpIdToHex(sent);

        if (keyFinding(stored)) {
          found++;
          expect(stored).toBe(stored.toLowerCase());
        }
      }

      // The draws reach the ids a key finds, many times over.
      expect(found).toBeGreaterThan(5000);
    });
  });

  test("the scope applies to a single conversation too", () => {
    const statement: Statement = LlmConversationService.buildCallsStatement(
      detailQuery({ excludedServiceIds: [SERVICE_B] }),
    );

    expect(statement.query).toContain("AND primaryEntityId NOT IN (");
  });

  test("a call's start and end are read to the millisecond, not the second", () => {
    const query: string =
      LlmConversationService.buildCallsStatement(detailQuery()).query;

    expect(query).toContain("intDiv(startTimeUnixNano, 1000000) AS startMs");
    expect(query).toContain("intDiv(endTimeUnixNano, 1000000) AS endMs");
    expect(query).not.toContain("toUnixTimestamp64Milli(");
    expect(query).not.toContain("ORDER BY startTime ASC");
  });
});

describe("reading rows back", () => {
  test("a list row: 64-bit counters arrive as strings", () => {
    const item: LlmConversationListItem | null =
      LlmConversationService.toListItem({
        conversationKey: "c:conv-9",
        conversationId: "conv-9",
        firstTraceId: "abc",
        startedAtMs: "1760086800000",
        endedAtMs: "1760086860000",
        callCount: "4",
        answerCount: "3",
        costUsd: 0.25,
        inputTokens: "1000",
        outputTokens: "250",
        failedCount: "1",
        refusedCount: "0",
        cutOffCount: "2",
        emptyCount: "0",
        flaggedCount: "0",
        slowestAnswerNano: "2500000000",
        title: "Where is my order?",
        models: ["gpt-4o", "", 7],
        people: ["ada@example.com"],
        serviceIds: ["s1"],
        agents: [],
      } as unknown as JSONObject);

    expect(item).toEqual({
      key: "c:conv-9",
      kind: LlmConversationKeyKind.Conversation,
      conversationId: "conv-9",
      traceId: "abc",
      title: "Where is my order?",
      startedAt: new Date(1760086800000).toISOString(),
      endedAt: new Date(1760086860000).toISOString(),
      durationMs: 60000,
      callCount: 4,
      answerCount: 3,
      costUsd: 0.25,
      inputTokens: 1000,
      outputTokens: 250,
      issueCounts: { failed: 1, refused: 0, cut_off: 2, empty: 0, flagged: 0 },
      slowestAnswerMs: 2500,
      models: ["gpt-4o"],
      people: ["ada@example.com"],
      serviceIds: ["s1"],
      agents: [],
    });
  });

  test("a row without a valid key is dropped", () => {
    expect(
      LlmConversationService.toListItem({ conversationKey: "x:1" }),
    ).toBeNull();
    expect(LlmConversationService.toListItem({})).toBeNull();
  });

  test("a summary row, latency in milliseconds", () => {
    const summary: LlmConversationSummary = LlmConversationService.toSummary({
      conversationCount: "3",
      callCount: "10",
      answerCount: "8",
      problemCallCount: "2",
      problemConversationCount: "1",
      failedCountConversations: "1",
      refusedCountConversations: "0",
      cutOffCountConversations: "0",
      emptyCountConversations: "0",
      flaggedCountConversations: "1",
      costUsd: 1.5,
      inputTokens: "100",
      outputTokens: "50",
      answerLatencyNano: [1500000000, 4000000000],
    } as unknown as JSONObject);

    expect(summary.medianAnswerMs).toBe(1500);
    expect(summary.p95AnswerMs).toBe(4000);
    expect(summary.issueConversationCounts).toEqual({
      failed: 1,
      refused: 0,
      cut_off: 0,
      empty: 0,
      flagged: 1,
    });
  });

  test("no answers means no latency, not a latency of 0", () => {
    const summary: LlmConversationSummary = LlmConversationService.toSummary({
      answerCount: "0",
      answerLatencyNano: [0, 0],
    } as unknown as JSONObject);

    expect(summary.medianAnswerMs).toBeNull();
    expect(summary.p95AnswerMs).toBeNull();
    expect(summary.conversationCount).toBe(0);
  });

  test("a call row: content parsed, a failed status always reads as failed", () => {
    const call: LlmConversationCall = LlmConversationService.toCall({
      spanId: "s1",
      traceId: "t1",
      parentSpanId: "",
      name: "chat gpt-4o",
      startMs: "1760086800000",
      endMs: "1760086801500",
      statusCode: 2,
      statusMessage: "boom",
      llmCallKind: "",
      llmOperation: "chat",
      llmRequestModel: "gpt-4o",
      llmResponseModel: "gpt-4o-2024-08-06",
      llmSystem: "openai",
      llmAgentName: "",
      llmToolName: "",
      llmInputTokens: 10,
      llmOutputTokens: 0,
      llmCost: 0.001,
      llmIssues: ["refused"],
      llmUserEmail: "",
      llmUserId: "user-7",
      primaryEntityId: "svc",
      attributes: {
        "gen_ai.input.messages": JSON.stringify([
          { role: "user", content: "Hi" },
        ]),
      },
      events:
        '[{"name":"gen_ai.evaluation.result","attributes":{"gen_ai.evaluation.score.label":"fail"}}]',
    } as unknown as JSONObject);

    expect(call.startMs).toBe(1760086800000);
    expect(call.endMs).toBe(1760086801500);
    expect(call.statusIsError).toBe(true);
    expect(call.issues).toEqual([
      LlmAnswerIssue.Failed,
      LlmAnswerIssue.Refused,
    ]);
    // An empty stored kind is derived again from the operation.
    expect(call.kind).toBe(LlmCallKind.Answer);
    // The model the provider served is the one shown.
    expect(call.model).toBe("gpt-4o-2024-08-06");
    expect(call.userLabel).toBe("user-7");
    expect(call.content.input[0]?.role).toBe("user");
    expect(call.content.evaluations[0]?.label).toBe("fail");
  });

  test("a call row with unreadable events and attributes still reads", () => {
    const call: LlmConversationCall = LlmConversationService.toCall({
      spanId: "s2",
      events: "{not json",
      attributes: "not an object",
      llmCallKind: "tool",
    } as unknown as JSONObject);

    expect(call.kind).toBe(LlmCallKind.Tool);
    expect(call.content.input).toEqual([]);
    expect(call.issues).toEqual([]);
    // A row with no email or id names nobody.
    expect(call.userLabel).toBe("");
  });

  /*
   * A conversation's calls name their person as the list and the Usage tab
   * do (#10631), so its header and transcript never call anyone
   * "[REDACTED]": the id past an email a rule hid, the hidden key when a
   * rule hid every name the call has, nobody when it named none.
   */
  test.each([
    [
      "its email, when no rule touched it",
      "ada@example.com",
      "user-7",
      "ada@example.com",
    ],
    ["its id, past a redacted email", "[REDACTED]", "user-7", "user-7"],
    ["its id, past a masked email", "a***@***.com", "user-7", "user-7"],
    [
      "its id, past a hashed email",
      "[HASHED:3f9a1c0e7b2d4a68]",
      "user-7",
      "user-7",
    ],
    [
      "its id, past an email a rule hid part of",
      "ada.[REDACTED]",
      "user-7",
      "user-7",
    ],
    [
      "the hidden key, when a rule redacted both",
      "[REDACTED]",
      "[REDACTED]",
      LLM_USAGE_HIDDEN_GROUP_KEY,
    ],
    [
      "the hidden key, for a masked email and no id",
      "a***@***.com",
      "",
      LLM_USAGE_HIDDEN_GROUP_KEY,
    ],
    [
      "the hidden key, for no email and a legacy token in the id",
      "",
      "auth0|[HASHED:3f9a1c0e]",
      LLM_USAGE_HIDDEN_GROUP_KEY,
    ],
    ["nobody, when it named nobody", "", "", ""],
    ["its id, past an email of whitespace", "   ", "user-7", "user-7"],
  ])(
    "a call's person is %s",
    (_case: string, email: string, id: string, person: string) => {
      const call: LlmConversationCall = LlmConversationService.toCall({
        spanId: "s3",
        llmUserEmail: email,
        llmUserId: id,
      } as unknown as JSONObject);

      expect(call.userLabel).toBe(person);
    },
  );
});

/*
 * The AI / LLM monitor's one read: the answers of a window and how many
 * were bad. The real-ClickHouse suite runs it; these pin its shape.
 */
describe("the answer count statement (the AI / LLM monitor)", () => {
  function countQuery(
    overrides: Partial<LlmAnswerCountQuery> = {},
  ): LlmAnswerCountQuery {
    return {
      projectId: PROJECT,
      startTime: new Date("2026-10-10T08:00:00.000Z"),
      endTime: new Date("2026-10-10T08:15:00.000Z"),
      issues: [LlmAnswerIssue.Refused, LlmAnswerIssue.CutOff],
      slowAnswerMs: null,
      ...overrides,
    };
  }

  test("reads AI calls of the project, in the window, still retained", () => {
    const sql: string =
      LlmConversationService.buildAnswerCountStatement(countQuery()).query;

    expect(sql).toContain("FROM SpanItemV3 WHERE projectId = ");
    expect(sql).toContain("AND isLlmSpan = 1");
    expect(sql).toContain("AND startTime >= ");
    expect(sql).toContain("AND startTime <= ");
    expect(sql).toContain("AND retentionDate >= now()");
    expect(
      paramValues(
        LlmConversationService.buildAnswerCountStatement(countQuery()),
      ),
    ).toContain(PROJECT.toString());
  });

  // #11334: a check's window holds its start and not its end.
  test("a check's window: from its start up to its end, not included", () => {
    const statement: ReturnType<
      typeof LlmConversationService.buildAnswerCountStatement
    > = LlmConversationService.buildAnswerCountStatement(
      countQuery({ includesEnd: false }),
    );

    expect(statement.query).toContain("AND startTime >= ");
    expect(statement.query).toContain("AND startTime < ");
    expect(statement.query).not.toContain("AND startTime <= ");
    // Both ends bound, never written into the text.
    expect(statement.query).not.toContain("2026-10-10");
    expect(paramValues(statement)).toEqual(
      expect.arrayContaining([
        expect.stringContaining("2026-10-10 08:00:00"),
        expect.stringContaining("2026-10-10 08:15:00"),
      ]),
    );
  });

  test("a window that holds both ends, said or not, reads both, as every other read", () => {
    for (const includesEnd of [true, undefined]) {
      const sql: string = LlmConversationService.buildAnswerCountStatement(
        countQuery({ includesEnd: includesEnd }),
      ).query;

      expect(sql).toContain("AND startTime <= ");
    }
  });

  test("only answers are counted: kind answer, or a pre-kind row with a model", () => {
    const sql: string =
      LlmConversationService.buildAnswerCountStatement(countQuery()).query;

    expect(sql).toContain(
      "countIf((llmCallKind = 'answer' OR (llmCallKind = '' AND llmRequestModel != ''))) AS answerCount",
    );
    // The bad count is a subset of the answers.
    expect(sql).toContain(
      "countIf((llmCallKind = 'answer' OR (llmCallKind = '' AND llmRequestModel != '')) AND (",
    );
  });

  /*
   * The monitor counts answers and adds up no tokens or cost, so nothing a
   * wrapper repeats reaches it: an agent run is not an answer.
   */
  test("it adds up no tokens or cost", () => {
    const sql: string =
      LlmConversationService.buildAnswerCountStatement(countQuery()).query;

    expect(sql).not.toContain("llmCost");
    expect(sql).not.toContain("llmInputTokens");
    expect(sql).not.toContain("llmOutputTokens");
    expect(sql).not.toContain("llmCallKind = 'agent'");
  });

  test("each problem it counts is one OR'd condition on llmIssues", () => {
    const sql: string =
      LlmConversationService.buildAnswerCountStatement(countQuery()).query;

    expect(sql).toContain(
      "AND (has(llmIssues, 'refused') OR has(llmIssues, 'cut_off'))) AS badAnswerCount",
    );
    expect(sql).not.toContain("has(llmIssues, 'empty')");
  });

  test("'failed' counts calls from before llmIssues by their status too", () => {
    const sql: string = LlmConversationService.buildAnswerCountStatement(
      countQuery({ issues: [LlmAnswerIssue.Failed] }),
    ).query;

    expect(sql).toContain(
      "AND ((statusCode = 2 OR has(llmIssues, 'failed')))) AS badAnswerCount",
    );
  });

  test("a slow-answer limit is a parameter in nanoseconds, never SQL text", () => {
    const statement: Statement =
      LlmConversationService.buildAnswerCountStatement(
        countQuery({ issues: [], slowAnswerMs: 30_000 }),
      );

    expect(statement.query).toContain("durationUnixNano > {p");
    expect(statement.query).toContain(":Int64}");
    expect(paramValues(statement)).toContain(30_000_000_000);
    expect(statement.query).not.toContain("30000000000");
  });

  test("problems and a slow limit together: either makes an answer bad", () => {
    const sql: string = LlmConversationService.buildAnswerCountStatement(
      countQuery({ issues: [LlmAnswerIssue.Flagged], slowAnswerMs: 2_500 }),
    ).query;

    expect(sql).toMatch(
      /AND \(has\(llmIssues, 'flagged'\) OR durationUnixNano > \{p\d+:Int64\}\)\) AS badAnswerCount/,
    );
  });

  test("nothing that makes an answer bad counts no answer as bad", () => {
    const sql: string = LlmConversationService.buildAnswerCountStatement(
      countQuery({ issues: [], slowAnswerMs: null }),
    ).query;

    expect(sql).toContain("toUInt64(0) AS badAnswerCount");
  });

  test("an unknown problem never reaches the SQL", () => {
    const sql: string = LlmConversationService.buildAnswerCountStatement(
      countQuery({
        issues: ["bogus') OR 1=1 --" as unknown as LlmAnswerIssue],
      }),
    ).query;

    expect(sql).not.toContain("bogus");
    expect(sql).toContain("toUInt64(0) AS badAnswerCount");
  });

  test("a model narrows to the answers that asked for it or were served by it", () => {
    const statement: Statement =
      LlmConversationService.buildAnswerCountStatement(
        countQuery({ model: "  gpt-4o'; --  " }),
      );

    expect(statement.query).toMatch(
      /AND \(llmRequestModel = \{p\d+:String\} OR llmResponseModel = \{p\d+:String\}\)/,
    );
    expect(paramValues(statement)).toContain("gpt-4o'; --");
    expect(statement.query).not.toContain("gpt-4o");
  });

  test("a blank model adds no condition", () => {
    const sql: string = LlmConversationService.buildAnswerCountStatement(
      countQuery({ model: "   " }),
    ).query;

    expect(sql).not.toContain("llmResponseModel");
  });

  test("the apps and the reader's scope are WHERE clauses", () => {
    const sql: string = LlmConversationService.buildAnswerCountStatement(
      countQuery({
        serviceIds: [SERVICE_A],
        excludedServiceIds: [SERVICE_B],
      }),
    ).query;

    expect(sql).toContain("AND primaryEntityId IN (");
    expect(sql).toContain("AND primaryEntityId NOT IN (");
    expect(sql).not.toContain("GROUP BY");
    expect(sql).not.toContain("HAVING");
  });

  test("a read cut short throws, it never answers an empty body", () => {
    const sql: string =
      LlmConversationService.buildAnswerCountStatement(countQuery()).query;

    expect(sql).toContain("timeout_overflow_mode = 'throw'");
    expect(sql).not.toContain("'break'");
  });
});
