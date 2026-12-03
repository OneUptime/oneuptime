import LlmConnectionPullRunner, {
  LLM_CHAT_IMPORT_BATCH_SIZE,
  LLM_CHAT_READ_DELAY_MS,
  LLM_CHAT_READ_MAX_DURATION_MS,
  LLM_CHAT_READ_MAX_REQUESTS,
  LlmChatSpanImporter,
  LlmConnectionPullOutcome,
} from "../../../../Server/Utils/LlmObservability/LlmConnectionPullRunner";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import LlmObservabilityConnection from "../../../../Models/DatabaseModels/LlmObservabilityConnection";
import Project from "../../../../Models/DatabaseModels/Project";
import Reseller from "../../../../Models/DatabaseModels/Reseller";
import TelemetryIngestionDisabled from "../../../../Server/Middleware/TelemetryIngestionDisabled";
import LlmModelPriceService from "../../../../Server/Services/LlmModelPriceService";
import LlmObservabilityConnectionService from "../../../../Server/Services/LlmObservabilityConnectionService";
import OpenTelemetryIngestService from "../../../../Server/Services/OpenTelemetryIngestService";
import ProjectService from "../../../../Server/Services/ProjectService";
import ResellerService from "../../../../Server/Services/ResellerService";
import SpanService from "../../../../Server/Services/SpanService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import LlmChatSpanPayload from "../../../../Server/Utils/LlmObservability/LlmChatSpanPayload";
import AzureOpenAIConnector from "../../../../Server/Utils/LlmObservability/Connectors/AzureOpenAI/AzureOpenAIConnector";
import LlmConnectorRegistry from "../../../../Server/Utils/LlmObservability/LlmConnectorRegistry";
import {
  LlmChatFetchOptions,
  LlmChatFetchResult,
  LlmConnectionSettings,
  LlmConnector,
  LlmConnectorCallOptions,
  LlmUsageFetchResult,
  LlmUsageWindow,
} from "../../../../Server/Utils/LlmObservability/LlmConnectorTypes";
import LlmProviderError from "../../../../Server/Utils/LlmObservability/LlmProviderError";
import LlmProviderUsageWriter from "../../../../Server/Utils/LlmObservability/LlmProviderUsageWriter";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../../Types/JSON";
import { LlmConnectionKind } from "../../../../Types/LlmObservability/LlmConnectionCatalog";
import LlmConnectionProvider from "../../../../Types/LlmObservability/LlmConnectionProvider";
import {
  LlmChatPartType,
  LlmChatRole,
  LlmChatTurn,
  LlmUsageRecord,
} from "../../../../Types/LlmObservability/LlmConnectionRecords";
import { LlmConnectionFailureKind } from "../../../../Types/LlmObservability/LlmConnectionTest";
import ObjectID from "../../../../Types/ObjectID";
import {
  FakeProviderApi,
  FakeResponse,
  createFakeProviderApi,
  json,
  queryValues,
} from "./FakeProviderApi";

/*
 * One read of one connection: the plan gate, the window or cursor a read
 * starts from, what it hands the writer or the trace ingest (turns already
 * imported are skipped; text is left out when the connection keeps none),
 * and what it records - when it read, what it found, the error without the
 * secret, where the next read resumes and when it comes.
 */

const PROJECT: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const SERVICE: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const CONNECTION: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const NOW: Date = new Date("2026-10-19T15:30:00Z");
const SECRET: string = "sk-admin-runner-secret-0001";

const MINUTE: number = 60 * 1000;

interface Recorded {
  id: ObjectID;
  data: JSONObject;
}

let recorded: Array<Recorded>;
let connection: LlmObservabilityConnection;
let connector: LlmConnector;
let writes: Array<{
  window: LlmUsageWindow;
  records: Array<LlmUsageRecord>;
  target: JSONObject;
}>;
let imported: Array<{ projectId: ObjectID; payload: JSONObject }>;
let chatOptions: Array<LlmChatFetchOptions>;
let existingSpanIds: Set<string>;

const importSpans: LlmChatSpanImporter = async (data: {
  projectId: ObjectID;
  payload: JSONObject;
}): Promise<void> => {
  imported.push(data);
};

function usageConnector(
  fetchUsage: (window: LlmUsageWindow) => Promise<LlmUsageFetchResult>,
): LlmConnector {
  return {
    provider: LlmConnectionProvider.OpenAI,
    kind: LlmConnectionKind.ProviderAccount,
    validateSettings: () => {},
    testConnection: async () => {
      throw new Error("not used");
    },
    fetchUsage: async (
      _settings: LlmConnectionSettings,
      window: LlmUsageWindow,
      _options: LlmConnectorCallOptions,
    ) => {
      return await fetchUsage(window);
    },
  };
}

function turn(index: number, conversation: string = "chat_1"): LlmChatTurn {
  return {
    turnId: `answer_${index}`,
    conversationId: conversation,
    conversationTitle: "Secret plans",
    personEmail: "erin@example.com",
    personId: "user_01",
    personName: "",
    model: "claude-opus-5-5",
    app: "",
    startedAt: new Date(NOW.getTime() - 60 * MINUTE + index * 1000),
    endedAt: new Date(NOW.getTime() - 60 * MINUTE + index * 1000 + 500),
    question: [
      {
        id: `q_${index}`,
        role: LlmChatRole.User,
        createdAt: new Date(NOW.getTime() - 60 * MINUTE),
        parts: [
          {
            type: LlmChatPartType.Text,
            text: `What about the merger ${index}?`,
          },
        ],
      },
    ],
    answer: [],
    url: "",
  };
}

function chatConnector(result: Partial<LlmChatFetchResult>): LlmConnector {
  return {
    provider: LlmConnectionProvider.ClaudeEnterprise,
    kind: LlmConnectionKind.CompanyTool,
    validateSettings: () => {},
    testConnection: async () => {
      throw new Error("not used");
    },
    fetchChats: async (
      _settings: LlmConnectionSettings,
      options: LlmChatFetchOptions,
    ) => {
      chatOptions.push(options);
      return {
        turns: [],
        deletedConversationIds: [],
        complete: true,
        nextState: { cursor: "2026-10-19T15:20:00.000Z" },
        requestCount: 3,
        warnings: [],
        ...result,
      };
    },
  };
}

function lastRecord(): JSONObject {
  expect(recorded.length).toBeGreaterThan(0);
  return recorded[recorded.length - 1]!.data;
}

async function run(): Promise<LlmConnectionPullOutcome> {
  return await LlmConnectionPullRunner.run(CONNECTION, {
    importSpans,
    now: () => {
      return NOW;
    },
  });
}

beforeEach(() => {
  recorded = [];
  writes = [];
  imported = [];
  chatOptions = [];
  existingSpanIds = new Set<string>();

  connection = new LlmObservabilityConnection();
  connection.id = CONNECTION;
  connection.projectId = PROJECT;
  connection.name = "OpenAI production";
  connection.provider = LlmConnectionProvider.OpenAI;
  connection.isEnabled = true;
  connection.storeConversationText = true;
  connection.pullState = { cursor: "2026-10-18T00:00:00.000Z" };

  jest
    .spyOn(LlmObservabilityConnectionService, "findOneById")
    .mockImplementation((async () => {
      return connection;
    }) as never);
  jest
    .spyOn(LlmObservabilityConnectionService, "updateOneById")
    .mockImplementation((async (data: { id: ObjectID; data: JSONObject }) => {
      recorded.push({ id: data.id, data: data.data });
    }) as never);
  jest
    .spyOn(LlmObservabilityConnectionService, "ensureTelemetryService")
    .mockResolvedValue({
      serviceId: SERVICE,
      serviceName: "OpenAI production",
    });
  jest
    .spyOn(LlmObservabilityConnectionService, "getConnectorSettings")
    .mockImplementation((async () => {
      return {
        provider: connection.provider,
        config: {},
        secrets: { adminKey: SECRET },
      };
    }) as never);
  jest
    .spyOn(LlmConnectionPullRunner, "isTelemetryAllowed")
    .mockResolvedValue(true);
  jest
    .spyOn(LlmConnectionPullRunner, "loadProjectPrices")
    .mockResolvedValue([]);
  jest
    .spyOn(OpenTelemetryIngestService, "telemetryServiceFromName")
    .mockResolvedValue({
      serviceId: SERVICE,
      serviceName: "OpenAI production",
      dataRententionInDays: 15,
      serviceRetentionConfig: null,
      serviceRetentionInDays: null,
      projectRetentionConfig: null,
      projectRetentionInDays: 45,
    } as never);
  jest.spyOn(LlmProviderUsageWriter, "write").mockImplementation((async (data: {
    window: LlmUsageWindow;
    records: Array<LlmUsageRecord>;
    target: JSONObject;
  }) => {
    writes.push(data);
    return {
      seriesCount: 6,
      pointsWritten: 4,
      inputTokens: 1000,
      outputTokens: 200,
      requests: 12,
      costUsd: 0.5,
      daysWithUsage: 1,
    };
  }) as never);
  jest
    .spyOn(LlmConnectionPullRunner, "findExistingSpanIds")
    .mockImplementation(async () => {
      return existingSpanIds;
    });

  connector = usageConnector(async () => {
    return {
      records: [
        {
          day: new Date("2026-10-19T00:00:00Z"),
          model: "gpt-4o",
          person: "ana@example.com",
          project: "Web",
          apiKey: "",
          inputTokens: 1000,
          outputTokens: 200,
          cacheReadTokens: 0,
          cacheWriteTokens: 0,
          requests: 12,
          costUsd: 0.5,
        },
      ],
      requestCount: 4,
      warnings: ["Key names could not be read."],
    };
  });
  jest.spyOn(LlmConnectorRegistry, "getConnector").mockImplementation(() => {
    return connector;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("LlmConnectionPullRunner.run - what is not read", () => {
  test("a connection that is off, or gone, is skipped without a trace", async () => {
    connection.isEnabled = false;
    expect((await run()).status).toBe("skipped");

    jest
      .spyOn(LlmObservabilityConnectionService, "findOneById")
      .mockResolvedValue(null);
    expect((await run()).status).toBe("skipped");

    expect(recorded).toEqual([]);
    expect(writes).toEqual([]);
  });

  test("a project whose plan has no telemetry is not read, says so, and is asked again tomorrow", async () => {
    jest
      .spyOn(LlmConnectionPullRunner, "isTelemetryAllowed")
      .mockResolvedValue(false);
    const fetchUsage: jest.Mock = jest.fn();
    connector = usageConnector(fetchUsage as never);

    const outcome: LlmConnectionPullOutcome = await run();

    expect(outcome.status).toBe("skipped");
    expect(fetchUsage).not.toHaveBeenCalled();
    expect(lastRecord()).toEqual({
      lastPulledAt: NOW,
      lastError:
        "AI connections are not part of this project's plan, or telemetry ingestion is turned off.",
      nextPullAt: new Date(NOW.getTime() + 24 * 60 * MINUTE),
    });
  });
});

describe("LlmConnectionPullRunner.run - a provider account", () => {
  test("reads from a few days before its last read and writes what it found", async () => {
    const outcome: LlmConnectionPullOutcome = await run();

    expect(outcome.status).toBe("success");
    expect(writes).toHaveLength(1);
    expect(writes[0]!.window).toEqual({
      startDay: new Date("2026-10-16T00:00:00Z"),
      endDay: new Date("2026-10-20T00:00:00Z"),
    });
    expect(writes[0]!.records).toHaveLength(1);
    expect(writes[0]!.target).toMatchObject({
      projectId: PROJECT,
      connectionId: CONNECTION,
      connectionName: "OpenAI production",
      genAiProviderName: "openai",
      serviceId: SERVICE,
      serviceName: "OpenAI production",
      // The project's metric retention: the service has none of its own.
      retentionInDays: 45,
      costIsEstimated: false,
      projectPriceOverrides: [],
    });
  });

  test("records the read, the cursor, what it found and when it reads next", async () => {
    await run();

    const data: JSONObject = lastRecord();
    expect(data).toMatchObject({
      lastPulledAt: NOW,
      lastSuccessfulPullAt: NOW,
      lastError: null,
      pullState: { cursor: "2026-10-19T00:00:00.000Z" },
      nextPullAt: new Date(NOW.getTime() + 15 * MINUTE),
    });
    expect(data["lastPullResult"]).toMatchObject({
      status: "success",
      kind: "usage",
      days: 4,
      daysWithUsage: 1,
      pointsWritten: 4,
      inputTokens: 1000,
      outputTokens: 200,
      requests: 12,
      costUsd: 0.5,
      requestCount: 4,
      warnings: ["Key names could not be read."],
    });
    expect(recorded[0]!.id).toEqual(CONNECTION);
  });

  test.each([
    [401, LlmConnectionFailureKind.Authentication, 60],
    [403, LlmConnectionFailureKind.Permission, 60],
    [429, LlmConnectionFailureKind.RateLimited, 15],
    [503, LlmConnectionFailureKind.Unavailable, 15],
  ])(
    "an HTTP %i is recorded as a %s failure, without the key, and read again in %i minutes",
    async (status: number, kind: LlmConnectionFailureKind, minutes: number) => {
      connector = usageConnector(async () => {
        throw LlmProviderError.from({
          error: new Error(
            `Data source responded with HTTP ${status}: {"error":"key ${SECRET} refused"}`,
          ),
          step: "usage report",
          providerTitle: "OpenAI",
        });
      });

      const outcome: LlmConnectionPullOutcome = await run();

      expect(outcome.status).toBe("failed");
      const data: JSONObject = lastRecord();
      expect(data["nextPullAt"]).toEqual(
        new Date(NOW.getTime() + minutes * MINUTE),
      );
      expect(data["lastPullResult"]).toMatchObject({
        status: "failed",
        failureKind: kind,
      });
      expect(String(data["lastError"])).toContain(`HTTP ${status}`);
      expect(JSON.stringify(data)).not.toContain(SECRET);
      // A failed read leaves the cursor where it was.
      expect(data["pullState"]).toBeUndefined();
      expect(data["lastSuccessfulPullAt"]).toBeUndefined();
      expect(writes).toEqual([]);
    },
  );

  test("a failure to set up the service is a failed read, never an escaped error", async () => {
    jest
      .spyOn(LlmObservabilityConnectionService, "ensureTelemetryService")
      .mockRejectedValue(new Error("deadlock detected"));

    const outcome: LlmConnectionPullOutcome = await run();

    expect(outcome.status).toBe("failed");
    expect(String(lastRecord()["lastError"])).toContain("deadlock detected");
  });

  test("a read whose outcome cannot be recorded still returns", async () => {
    jest
      .spyOn(LlmObservabilityConnectionService, "updateOneById")
      .mockRejectedValue(new Error("connection terminated"));

    await expect(run()).resolves.toMatchObject({ status: "success" });
  });
});

describe("LlmConnectionPullRunner.run - a company AI tool", () => {
  beforeEach(() => {
    connection.provider = LlmConnectionProvider.ClaudeEnterprise;
    connection.name = "Claude at Acme";
    connection.pullState = { cursor: "2026-10-19T15:00:00.000Z" };
  });

  test("reads since its cursor, up to a few minutes ago, within a budget", async () => {
    connector = chatConnector({});

    await run();

    expect(chatOptions).toHaveLength(1);
    expect(chatOptions[0]).toMatchObject({
      state: { cursor: "2026-10-19T15:00:00.000Z" },
      backfillStart: new Date(NOW.getTime() - 7 * 24 * 60 * MINUTE),
      windowEnd: new Date(NOW.getTime() - LLM_CHAT_READ_DELAY_MS),
      maxRequests: LLM_CHAT_READ_MAX_REQUESTS,
      maxDurationMs: LLM_CHAT_READ_MAX_DURATION_MS,
    });
    expect(chatOptions[0]!.now!()).toEqual(NOW);
  });

  test("imports only the turns not imported before, as GenAI spans of the connection's service", async () => {
    connector = chatConnector({
      turns: [turn(1), turn(2), turn(3, "chat_2")],
      deletedConversationIds: ["chat_9"],
    });
    existingSpanIds = new Set([
      LlmChatSpanPayload.spanIdOf(CONNECTION.toString(), "answer_2"),
    ]);

    const outcome: LlmConnectionPullOutcome = await run();

    expect(imported).toHaveLength(1);
    expect(imported[0]!.projectId).toEqual(PROJECT);
    const spans: Array<JSONObject> = (
      (imported[0]!.payload["resourceSpans"] as Array<JSONObject>)[0]![
        "scopeSpans"
      ] as Array<JSONObject>
    )[0]!["spans"] as Array<JSONObject>;
    expect(
      spans.map((span: JSONObject) => {
        return span["spanId"];
      }),
    ).toEqual([
      LlmChatSpanPayload.spanIdOf(CONNECTION.toString(), "answer_1"),
      LlmChatSpanPayload.spanIdOf(CONNECTION.toString(), "answer_3"),
    ]);
    expect(JSON.stringify(imported[0]!.payload)).toContain(
      "What about the merger 1?",
    );

    expect(outcome.status).toBe("success");
    expect(lastRecord()).toMatchObject({
      pullState: { cursor: "2026-10-19T15:20:00.000Z" },
      nextPullAt: new Date(NOW.getTime() + 15 * MINUTE),
    });
    expect(lastRecord()["lastPullResult"]).toMatchObject({
      kind: "conversations",
      turnsRead: 3,
      turnsImported: 2,
      conversationsImported: 2,
      deletedConversations: 1,
      complete: true,
    });
  });

  test("a turn read twice in one read is imported once", async () => {
    connector = chatConnector({ turns: [turn(1), turn(1), turn(2)] });

    await run();

    const spans: Array<JSONObject> = (
      (imported[0]!.payload["resourceSpans"] as Array<JSONObject>)[0]![
        "scopeSpans"
      ] as Array<JSONObject>
    )[0]!["spans"] as Array<JSONObject>;
    expect(spans).toHaveLength(2);
    expect(lastRecord()["lastPullResult"]).toMatchObject({
      turnsRead: 3,
      turnsImported: 2,
    });
  });

  test("a connection that keeps no text imports who, when and which model - and nothing anyone wrote", async () => {
    connection.storeConversationText = false;
    connector = chatConnector({ turns: [turn(1)] });

    await run();

    const payload: string = JSON.stringify(imported[0]!.payload);
    expect(payload).not.toContain("merger");
    expect(payload).not.toContain("Secret plans");
    expect(payload).toContain("erin@example.com");
  });

  test("a read that stopped part way continues in a minute from where it stopped", async () => {
    connector = chatConnector({
      turns: [turn(1)],
      complete: false,
      nextState: {
        cursor: "2026-10-19T15:00:00.000Z",
        windowStart: "a",
        windowEnd: "b",
        nextIndex: 40,
      },
    });

    const outcome: LlmConnectionPullOutcome = await run();

    expect(outcome.status).toBe("partial");
    expect(lastRecord()).toMatchObject({
      pullState: {
        cursor: "2026-10-19T15:00:00.000Z",
        windowStart: "a",
        windowEnd: "b",
        nextIndex: 40,
      },
      nextPullAt: new Date(NOW.getTime() + MINUTE),
    });
  });

  test("turns go to the ingest in batches", async () => {
    const turns: Array<LlmChatTurn> = Array.from(
      { length: LLM_CHAT_IMPORT_BATCH_SIZE * 2 + 1 },
      (_: unknown, index: number) => {
        return turn(index, `chat_${index % 5}`);
      },
    );
    connector = chatConnector({ turns });

    await run();

    expect(
      imported.map((call: { payload: JSONObject }) => {
        return (
          (
            (call.payload["resourceSpans"] as Array<JSONObject>)[0]![
              "scopeSpans"
            ] as Array<JSONObject>
          )[0]!["spans"] as Array<JSONObject>
        ).length;
      }),
    ).toEqual([LLM_CHAT_IMPORT_BATCH_SIZE, LLM_CHAT_IMPORT_BATCH_SIZE, 1]);
    expect(lastRecord()["lastPullResult"]).toMatchObject({
      turnsImported: LLM_CHAT_IMPORT_BATCH_SIZE * 2 + 1,
      conversationsImported: 5,
    });
  });

  test("an ingest that fails fails the read, and the cursor stays for the next one", async () => {
    connector = chatConnector({ turns: [turn(1)] });

    const outcome: LlmConnectionPullOutcome = await LlmConnectionPullRunner.run(
      CONNECTION,
      {
        importSpans: async () => {
          throw new Error("queue full");
        },
        now: () => {
          return NOW;
        },
      },
    );

    expect(outcome.status).toBe("failed");
    expect(lastRecord()["pullState"]).toBeUndefined();
  });
});

describe("LlmConnectionPullRunner helpers", () => {
  test.each([
    [{ outcome: "partial" as const }, 1],
    [{ outcome: "success" as const }, 15],
    [{ outcome: "failed" as const }, 15],
    [
      {
        outcome: "failed" as const,
        failureKind: LlmConnectionFailureKind.Authentication,
      },
      60,
    ],
    [
      {
        outcome: "failed" as const,
        failureKind: LlmConnectionFailureKind.Permission,
      },
      60,
    ],
    [
      {
        outcome: "failed" as const,
        failureKind: LlmConnectionFailureKind.RateLimited,
      },
      15,
    ],
  ])("next read after %j: %i minutes", (data: JSONObject, minutes: number) => {
    expect(
      LlmConnectionPullRunner.nextPullAt({
        now: NOW,
        intervalInMinutes: 15,
        ...data,
      } as Parameters<typeof LlmConnectionPullRunner.nextPullAt>[0]),
    ).toEqual(new Date(NOW.getTime() + minutes * MINUTE));
  });

  test("a long interval is kept after a failure", () => {
    expect(
      LlmConnectionPullRunner.nextPullAt({
        now: NOW,
        intervalInMinutes: 60,
        outcome: "failed",
      }),
    ).toEqual(new Date(NOW.getTime() + 60 * MINUTE));
  });

  test("a stored resume point is read back only as far as it makes sense", () => {
    expect(
      LlmConnectionPullRunner.readPullState({
        cursor: "2026-10-19T15:00:00.000Z",
        windowStart: 5,
        windowEnd: "",
        pageToken: "abc",
        nextIndex: -1,
        extra: "ignored",
      }),
    ).toEqual({
      cursor: "2026-10-19T15:00:00.000Z",
      windowStart: undefined,
      windowEnd: undefined,
      pageToken: "abc",
      nextIndex: undefined,
    });
    expect(
      LlmConnectionPullRunner.readPullState({ nextIndex: 3 }).nextIndex,
    ).toBe(3);
    expect(LlmConnectionPullRunner.readPullState(null)).toEqual({
      cursor: undefined,
      windowStart: undefined,
      windowEnd: undefined,
      pageToken: undefined,
      nextIndex: undefined,
    });
    expect(
      LlmConnectionPullRunner.readPullState([1, 2]).cursor,
    ).toBeUndefined();
  });
});

describe("LlmConnectionPullRunner.isTelemetryAllowed", () => {
  beforeEach(() => {
    (
      LlmConnectionPullRunner.isTelemetryAllowed as unknown as jest.Mock
    ).mockRestore?.();
  });

  function project(resellerId?: ObjectID): Project {
    const value: Project = new Project();
    value.id = PROJECT;
    if (resellerId) {
      value.resellerId = resellerId;
    }
    return value;
  }

  test("an installation with telemetry ingestion off reads nothing", async () => {
    jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(true);
    const findProject: jest.SpiedFunction<typeof ProjectService.findOneById> =
      jest.spyOn(ProjectService, "findOneById");

    expect(await LlmConnectionPullRunner.isTelemetryAllowed(PROJECT)).toBe(
      false,
    );
    expect(findProject).not.toHaveBeenCalled();
  });

  test("a project of no reseller reads; a reseller's project reads only with telemetry features", async () => {
    jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(false);
    const reseller: Reseller = new Reseller();
    reseller.enableTelemetryFeatures = false;
    const resellerId: ObjectID = ObjectID.generate();

    jest.spyOn(ProjectService, "findOneById").mockResolvedValueOnce(project());
    expect(await LlmConnectionPullRunner.isTelemetryAllowed(PROJECT)).toBe(
      true,
    );

    jest
      .spyOn(ProjectService, "findOneById")
      .mockResolvedValue(project(resellerId));
    jest.spyOn(ResellerService, "findOneById").mockResolvedValueOnce(reseller);
    expect(await LlmConnectionPullRunner.isTelemetryAllowed(PROJECT)).toBe(
      false,
    );

    reseller.enableTelemetryFeatures = true;
    jest.spyOn(ResellerService, "findOneById").mockResolvedValueOnce(reseller);
    expect(await LlmConnectionPullRunner.isTelemetryAllowed(PROJECT)).toBe(
      true,
    );

    jest.spyOn(ProjectService, "findOneById").mockResolvedValueOnce(null);
    expect(await LlmConnectionPullRunner.isTelemetryAllowed(PROJECT)).toBe(
      false,
    );
  });
});

describe("LlmConnectionPullRunner.findExistingSpanIds", () => {
  beforeEach(() => {
    (
      LlmConnectionPullRunner.findExistingSpanIds as unknown as jest.Mock
    ).mockRestore?.();
  });

  test("asks the connection's service for the ids, a thousand at a time, every value a parameter", async () => {
    const statements: Array<Statement> = [];
    jest.spyOn(SpanService, "executeQuery").mockImplementation((async (
      statement: Statement,
    ) => {
      statements.push(statement);
      return {
        json: async () => {
          return { data: [{ spanId: "ABCDEF0123456789" }, { spanId: 7 }] };
        },
      };
    }) as never);

    const ids: Array<string> = Array.from(
      { length: 1500 },
      (_: unknown, index: number) => {
        return index.toString(16).padStart(16, "0");
      },
    );

    const found: Set<string> =
      await LlmConnectionPullRunner.findExistingSpanIds({
        projectId: PROJECT,
        serviceId: SERVICE,
        spanIds: ids,
        from: new Date("2026-10-18T00:00:00Z"),
        to: new Date("2026-10-20T00:00:00Z"),
      });

    expect(found).toEqual(new Set(["abcdef0123456789"]));
    expect(statements).toHaveLength(2);
    expect(statements[0]!.query).toContain(
      `SELECT spanId FROM ${AnalyticsTableName.Span}`,
    );
    expect(statements[0]!.query).not.toContain(PROJECT.toString());

    const values: Array<unknown> = Object.values(statements[0]!.query_params);
    expect(values).toEqual(
      expect.arrayContaining([PROJECT.toString(), SERVICE.toString()]),
    );
    expect(
      values.find((value: unknown) => {
        return Array.isArray(value);
      }),
    ).toHaveLength(1000);
    expect(
      Object.values(statements[1]!.query_params).find((value: unknown) => {
        return Array.isArray(value);
      }),
    ).toHaveLength(500);
  });
});

describe("LlmConnectionPullRunner.loadProjectPrices", () => {
  beforeEach(() => {
    (
      LlmConnectionPullRunner.loadProjectPrices as unknown as jest.Mock
    ).mockRestore?.();
  });

  test("the project's enabled prices, normalized", async () => {
    jest.spyOn(LlmModelPriceService, "findBy").mockResolvedValue([
      {
        modelPrefix: " GPT-4o ",
        inputPricePerMillionTokensInUSD: 1,
        outputPricePerMillionTokensInUSD: 2,
      },
      { modelPrefix: "", inputPricePerMillionTokensInUSD: 9 },
    ] as never);

    expect(await LlmConnectionPullRunner.loadProjectPrices(PROJECT)).toEqual([
      {
        modelPrefix: "gpt-4o",
        inputPricePerMillionTokensInUSD: 1,
        outputPricePerMillionTokensInUSD: 2,
      },
    ]);
  });
});

/*
 * ---------------------------------------------------------------------------
 * What a provider account's reads have covered (#5776)
 * ---------------------------------------------------------------------------
 *
 * After the first read, a provider account reads only the last few days, so
 * a read that found nothing said "No usage yet" about an account that had
 * spent money all month. Each read now keeps, on its result, the newest day
 * any read found usage on and the first day ever read; the Connect page
 * says "No usage since <day>" or "Last usage <day>" from them.
 */
function usageRecord(overrides: Partial<LlmUsageRecord>): LlmUsageRecord {
  return {
    day: new Date("2026-10-19T00:00:00Z"),
    model: "gpt-4o",
    person: "",
    project: "",
    apiKey: "",
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    requests: 0,
    costUsd: 0,
    ...overrides,
  };
}

const WINDOW: LlmUsageWindow = {
  startDay: new Date("2026-10-16T00:00:00Z"),
  endDay: new Date("2026-10-20T00:00:00Z"),
};

describe("LlmConnectionPullRunner.getUsageCoverage", () => {
  test("a first read: read since its window's first day, usage on its newest day with any", () => {
    expect(
      LlmConnectionPullRunner.getUsageCoverage({
        previous: undefined,
        window: WINDOW,
        records: [
          usageRecord({
            day: new Date("2026-10-17T00:00:00Z"),
            inputTokens: 10,
          }),
          usageRecord({ day: new Date("2026-10-18T00:00:00Z"), requests: 2 }),
          usageRecord({ day: new Date("2026-10-16T00:00:00Z"), costUsd: 1 }),
        ],
      }),
    ).toEqual({
      newestUsageDay: "2026-10-18T00:00:00.000Z",
      readSince: "2026-10-16T00:00:00.000Z",
    });
  });

  test.each([
    ["input tokens", { inputTokens: 1 }],
    ["output tokens", { outputTokens: 1 }],
    ["requests", { requests: 1 }],
    ["cost", { costUsd: 0.01 }],
  ])(
    "a day with only %s is a day with usage",
    (_name: string, overrides: Partial<LlmUsageRecord>) => {
      expect(
        LlmConnectionPullRunner.getUsageCoverage({
          previous: undefined,
          window: WINDOW,
          records: [usageRecord(overrides)],
        }).newestUsageDay,
      ).toBe("2026-10-19T00:00:00.000Z");
    },
  );

  test("a row of zeros is not usage: an account the provider lists with nothing used", () => {
    expect(
      LlmConnectionPullRunner.getUsageCoverage({
        previous: undefined,
        window: WINDOW,
        records: [
          usageRecord({ day: new Date("2026-10-19T00:00:00Z") }),
          usageRecord({
            day: new Date("2026-10-18T00:00:00Z"),
            cacheReadTokens: 50,
          }),
        ],
      }).newestUsageDay,
    ).toBeUndefined();
  });

  test("a read that found nothing keeps the day an earlier read found usage on", () => {
    expect(
      LlmConnectionPullRunner.getUsageCoverage({
        previous: {
          kind: "usage",
          newestUsageDay: "2026-09-30T00:00:00.000Z",
          readSince: "2026-09-01T00:00:00.000Z",
        },
        window: WINDOW,
        records: [],
      }),
    ).toEqual({
      newestUsageDay: "2026-09-30T00:00:00.000Z",
      readSince: "2026-09-01T00:00:00.000Z",
    });
  });

  test("a newer day with usage replaces the earlier one; an older one does not", () => {
    const previous: JSONObject = {
      newestUsageDay: "2026-10-18T00:00:00.000Z",
      readSince: "2026-10-01T00:00:00.000Z",
    };

    expect(
      LlmConnectionPullRunner.getUsageCoverage({
        previous,
        window: WINDOW,
        records: [
          usageRecord({
            day: new Date("2026-10-19T00:00:00Z"),
            outputTokens: 4,
          }),
        ],
      }).newestUsageDay,
    ).toBe("2026-10-19T00:00:00.000Z");

    expect(
      LlmConnectionPullRunner.getUsageCoverage({
        previous,
        window: WINDOW,
        records: [
          usageRecord({
            day: new Date("2026-10-16T00:00:00Z"),
            outputTokens: 4,
          }),
        ],
      }).newestUsageDay,
    ).toBe("2026-10-18T00:00:00.000Z");
  });

  test("read since is the earliest day any read covered", () => {
    expect(
      LlmConnectionPullRunner.getUsageCoverage({
        previous: { readSince: "2026-10-18T00:00:00.000Z" },
        window: WINDOW,
        records: [],
      }).readSince,
    ).toBe("2026-10-16T00:00:00.000Z");

    expect(
      LlmConnectionPullRunner.getUsageCoverage({
        previous: { readSince: "2026-08-01T00:00:00.000Z" },
        window: WINDOW,
        records: [],
      }).readSince,
    ).toBe("2026-08-01T00:00:00.000Z");
  });

  test("a usage day is the day it started, whatever time of day the provider stamped", () => {
    expect(
      LlmConnectionPullRunner.getUsageCoverage({
        previous: undefined,
        window: WINDOW,
        records: [
          usageRecord({
            day: new Date("2026-10-19T13:45:00Z"),
            inputTokens: 1,
          }),
        ],
      }).newestUsageDay,
    ).toBe("2026-10-19T00:00:00.000Z");
  });

  test.each([
    ["nothing", null],
    ["a result of another kind", { kind: "chat", importedTurns: 4 }],
    [
      "values that are not days",
      { newestUsageDay: "yesterday", readSince: 12 },
    ],
    ["empty values", { newestUsageDay: "", readSince: "" }],
  ])(
    "an earlier result with %s is read as no coverage, never thrown",
    (_name: string, previous: JSONObject | null) => {
      expect(
        LlmConnectionPullRunner.getUsageCoverage({
          previous,
          window: WINDOW,
          records: [],
        }),
      ).toEqual({
        newestUsageDay: undefined,
        readSince: "2026-10-16T00:00:00.000Z",
      });
    },
  );
});

describe("LlmConnectionPullRunner.run - what a provider account's reads have covered", () => {
  test("a read keeps the newest day with usage and the first day read on its result", async () => {
    await run();

    expect(lastRecord()["lastPullResult"]).toMatchObject({
      kind: "usage",
      newestUsageDay: "2026-10-19T00:00:00.000Z",
      readSince: "2026-10-16T00:00:00.000Z",
    });
  });

  test("a read that finds nothing keeps what earlier reads covered", async () => {
    connection.lastPullResult = {
      status: "success",
      kind: "usage",
      newestUsageDay: "2026-09-12T00:00:00.000Z",
      readSince: "2026-09-01T00:00:00.000Z",
    };
    connector = usageConnector(async () => {
      return { records: [], requestCount: 2, warnings: [] };
    });

    await run();

    expect(lastRecord()["lastPullResult"]).toMatchObject({
      status: "success",
      kind: "usage",
      newestUsageDay: "2026-09-12T00:00:00.000Z",
      readSince: "2026-09-01T00:00:00.000Z",
    });
  });

  test("a read that never found usage says so by leaving the day out", async () => {
    connector = usageConnector(async () => {
      return { records: [], requestCount: 2, warnings: [] };
    });

    await run();

    const result: JSONObject = lastRecord()["lastPullResult"] as JSONObject;

    expect(result["readSince"]).toBe("2026-10-16T00:00:00.000Z");
    expect(Object.keys(result)).not.toContain("newestUsageDay");
  });

  test("the earlier result is read with the connection", async () => {
    const findOneById: jest.SpiedFunction<
      typeof LlmObservabilityConnectionService.findOneById
    > = jest.spyOn(LlmObservabilityConnectionService, "findOneById");

    await run();

    const select: JSONObject = (
      findOneById.mock.calls[0]![0] as unknown as { select: JSONObject }
    ).select;

    expect(select["lastPullResult"]).toBe(true);
  });

  test("a provider read resource by resource says how many resources it read", async () => {
    connector = usageConnector(async () => {
      return {
        records: [],
        requestCount: 1,
        warnings: [],
        resources: 0,
      };
    });

    await run();

    expect(lastRecord()["lastPullResult"]).toMatchObject({ resources: 0 });

    connector = usageConnector(async () => {
      return {
        records: [],
        requestCount: 3,
        warnings: [],
        resources: 2,
      };
    });

    await run();

    expect(lastRecord()["lastPullResult"]).toMatchObject({ resources: 2 });
  });

  test("a provider that reports one account says nothing about resources", async () => {
    await run();

    expect(
      Object.keys(lastRecord()["lastPullResult"] as JSONObject),
    ).not.toContain("resources");
  });

  /*
   * #12551: a failed read stored a result with none of this, so the next
   * read that worked started it again from its own few days - "No usage
   * since" the day before yesterday, about an account read for a month.
   */
  test("a failed read keeps what the reads covered, and nothing new", async () => {
    connection.lastPullResult = {
      status: "success",
      kind: "usage",
      newestUsageDay: "2026-09-12T00:00:00.000Z",
      readSince: "2026-09-01T00:00:00.000Z",
    };
    connector = usageConnector(async () => {
      throw LlmProviderError.from({
        error: new Error("Data source responded with HTTP 503: down"),
        step: "usage report",
        providerTitle: "OpenAI",
      });
    });

    await run();

    const result: JSONObject = lastRecord()["lastPullResult"] as JSONObject;

    expect(result).toMatchObject({
      status: "failed",
      failureKind: LlmConnectionFailureKind.Unavailable,
      newestUsageDay: "2026-09-12T00:00:00.000Z",
      readSince: "2026-09-01T00:00:00.000Z",
    });
    expect(Object.keys(result)).not.toContain("kind");
  });
});

/*
 * #12551: what a provider account's reads covered outlives a failed read,
 * and a read that found nothing to read - an Azure subscription whose
 * resources the app registration may not read - no longer moves the reads
 * on past days nobody read.
 */
describe("LlmConnectionPullRunner - reads that fail, and reads that start over", () => {
  const COVERED: JSONObject = {
    status: "success",
    kind: "usage",
    days: 4,
    newestUsageDay: "2026-09-30T00:00:00.000Z",
    readSince: "2026-09-19T00:00:00.000Z",
    members: 12,
    activeMembers: 5,
    resources: 3,
    costUsd: 41.5,
    inputTokens: 1200,
    requestCount: 7,
    warnings: ["Key names could not be read."],
  };

  // The first window of a new connection on NOW: its last 30 days.
  const FIRST_WINDOW: LlmUsageWindow = {
    startDay: new Date("2026-09-20T00:00:00Z"),
    endDay: new Date("2026-10-20T00:00:00Z"),
  };

  function failing(status: number): LlmConnector {
    return usageConnector(async () => {
      throw LlmProviderError.from({
        error: new Error(`Data source responded with HTTP ${status}: no`),
        step: "usage report",
        providerTitle: "OpenAI",
      });
    });
  }

  describe("getKeptAfterFailure", () => {
    test("keeps the newest day with usage, the first day read and the people's counts", () => {
      expect(LlmConnectionPullRunner.getKeptAfterFailure(COVERED)).toEqual({
        newestUsageDay: "2026-09-30T00:00:00.000Z",
        readSince: "2026-09-19T00:00:00.000Z",
        members: 12,
        activeMembers: 5,
      });
    });

    test("keeps no figure of the read before: the failed one read none", () => {
      const kept: JSONObject =
        LlmConnectionPullRunner.getKeptAfterFailure(COVERED);

      for (const key of [
        "status",
        "kind",
        "days",
        "resources",
        "costUsd",
        "inputTokens",
        "requestCount",
        "warnings",
      ]) {
        expect(Object.keys(kept)).not.toContain(key);
      }
    });

    test.each([
      ["nothing", undefined],
      ["null", null],
      ["a company AI tool's result", { kind: "conversations", turnsRead: 4 }],
      [
        "values of the wrong shape",
        {
          newestUsageDay: "yesterday",
          readSince: 12,
          members: -1,
          activeMembers: "5",
        },
      ],
      ["a failed result", { status: "failed", failureKind: "permission" }],
    ])(
      "an earlier result with %s keeps nothing, never throws",
      (_name: string, previous: JSONObject | null | undefined) => {
        expect(LlmConnectionPullRunner.getKeptAfterFailure(previous)).toEqual(
          {},
        );
      },
    );

    test("a failed result keeps what it kept, so failure after failure loses nothing", () => {
      const first: JSONObject = {
        ...LlmConnectionPullRunner.getKeptAfterFailure(COVERED),
        status: "failed",
        failureKind: "unavailable",
      };

      expect(LlmConnectionPullRunner.getKeptAfterFailure(first)).toEqual(
        LlmConnectionPullRunner.getKeptAfterFailure(COVERED),
      );
    });
  });

  describe("readsStartOver", () => {
    test("a read that found no resource to read starts the reads over", () => {
      expect(
        LlmConnectionPullRunner.readsStartOver({
          status: "success",
          kind: "usage",
          resources: 0,
        }),
      ).toBe(true);
    });

    test.each([
      ["resources read", { status: "success", kind: "usage", resources: 2 }],
      ["no resource count", { status: "success", kind: "usage" }],
      ["a count that is not a number", { resources: "0" }],
      ["a failed result", { status: "failed", failureKind: "permission" }],
      ["nothing", undefined],
      ["null", null],
    ])(
      "a result with %s does not",
      (_name: string, previous: JSONObject | null | undefined) => {
        expect(LlmConnectionPullRunner.readsStartOver(previous)).toBe(false);
      },
    );
  });

  describe("run", () => {
    test.each([
      [503, LlmConnectionFailureKind.Unavailable],
      [429, LlmConnectionFailureKind.RateLimited],
      [403, LlmConnectionFailureKind.Permission],
      [401, LlmConnectionFailureKind.Authentication],
    ])(
      "an HTTP %i keeps, on its result, what the reads covered and the people, with the %s failure",
      async (status: number, kind: LlmConnectionFailureKind) => {
        connection.lastPullResult = COVERED;
        connector = failing(status);

        await run();

        const data: JSONObject = lastRecord();

        expect(data["lastPullResult"]).toEqual({
          newestUsageDay: "2026-09-30T00:00:00.000Z",
          readSince: "2026-09-19T00:00:00.000Z",
          members: 12,
          activeMembers: 5,
          status: "failed",
          failureKind: kind,
          durationMs: expect.any(Number),
          finishedAt: expect.any(String),
        });
        // Where the reads got to is kept: the failed read read nothing.
        expect(Object.keys(data)).not.toContain("pullState");
      },
    );

    test("the read that works after a failed one goes on from what the reads covered, not from its own few days", async () => {
      connection.lastPullResult = COVERED;
      connector = failing(503);

      await run();

      // The failed read's result is the one the next read finds.
      connection.lastPullResult = lastRecord()["lastPullResult"] as JSONObject;
      connector = usageConnector(async () => {
        return { records: [], requestCount: 2, warnings: [] };
      });

      await run();

      expect(lastRecord()["lastPullResult"]).toMatchObject({
        status: "success",
        kind: "usage",
        newestUsageDay: "2026-09-30T00:00:00.000Z",
        readSince: "2026-09-19T00:00:00.000Z",
      });
    });

    test("after a read that found no resource, the next read is a first read: its last 30 days, from nothing it had covered", async () => {
      connection.lastPullResult = {
        status: "success",
        kind: "usage",
        resources: 0,
        readSince: "2026-09-01T00:00:00.000Z",
        warnings: [
          "No Azure OpenAI or Foundry resource was found in the subscription.",
        ],
      };
      connection.pullState = { cursor: "2026-10-18T00:00:00.000Z" };
      const windows: Array<LlmUsageWindow> = [];
      connector = usageConnector(async (window: LlmUsageWindow) => {
        windows.push(window);
        return {
          records: [
            usageRecord({
              day: new Date("2026-09-25T00:00:00Z"),
              inputTokens: 500,
            }),
          ],
          requestCount: 4,
          warnings: [],
          resources: 2,
        };
      });

      await run();

      // Not 2026-10-16, three days before the cursor: the reads start over.
      expect(windows).toEqual([FIRST_WINDOW]);
      expect(writes[0]!.window).toEqual(FIRST_WINDOW);
      expect(lastRecord()).toMatchObject({
        lastSuccessfulPullAt: NOW,
        lastError: null,
        pullState: { cursor: "2026-10-19T00:00:00.000Z" },
      });
      expect(lastRecord()["lastPullResult"]).toMatchObject({
        status: "success",
        resources: 2,
        days: 30,
        newestUsageDay: "2026-09-25T00:00:00.000Z",
        readSince: "2026-09-20T00:00:00.000Z",
      });
    });

    test("a failed read after one that found no resource clears where the reads got to, so the next starts over too", async () => {
      connection.lastPullResult = {
        status: "success",
        kind: "usage",
        resources: 0,
        readSince: "2026-09-01T00:00:00.000Z",
      };
      connection.pullState = { cursor: "2026-10-18T00:00:00.000Z" };
      connector = failing(403);

      await run();

      const data: JSONObject = lastRecord();

      expect(data["pullState"]).toBeNull();
      expect(data["lastPullResult"]).toEqual({
        status: "failed",
        failureKind: LlmConnectionFailureKind.Permission,
        durationMs: expect.any(Number),
        finishedAt: expect.any(String),
      });
      expect(data["nextPullAt"]).toEqual(new Date(NOW.getTime() + 60 * MINUTE));

      // The next read finds the failed result and no cursor: a first read.
      connection.lastPullResult = data["lastPullResult"] as JSONObject;
      delete connection.pullState;
      const windows: Array<LlmUsageWindow> = [];
      connector = usageConnector(async (window: LlmUsageWindow) => {
        windows.push(window);
        return { records: [], requestCount: 1, warnings: [], resources: 1 };
      });

      await run();

      expect(windows).toEqual([FIRST_WINDOW]);
    });

    test("a read after one that read resources goes on from where it got to", async () => {
      connection.lastPullResult = COVERED;
      const windows: Array<LlmUsageWindow> = [];
      connector = usageConnector(async (window: LlmUsageWindow) => {
        windows.push(window);
        return { records: [], requestCount: 1, warnings: [], resources: 3 };
      });

      await run();

      expect(windows).toEqual([
        {
          startDay: new Date("2026-10-16T00:00:00Z"),
          endDay: new Date("2026-10-20T00:00:00Z"),
        },
      ]);
    });
  });
});

/*
 * #12551, end to end: an Azure OpenAI / Foundry connection whose app
 * registration may read no resource in the subscription, through the read
 * loop with the real connector against a fake Azure. It is not working -
 * a missing role, tried again in an hour - and its reads do not move on,
 * so the read after the role is given brings in the account's last 30
 * days, not its last 3.
 */
describe("LlmConnectionPullRunner.run - an Azure subscription the app registration may read no resource in", () => {
  const TENANT: string = "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c";
  const CLIENT: string = "00001111-aaaa-2222-bbbb-3333cccc4444";
  const SUBSCRIPTION: string = "d0cfe6b2-9ac0-4464-9919-dccaee2e48c0";
  const CLIENT_SECRET: string = "client~secret~value~for~runner~5678";
  const ACCOUNT: string = `/subscriptions/${SUBSCRIPTION}/resourceGroups/ai/providers/Microsoft.CognitiveServices/accounts/foundry-east`;

  let visible: Array<JSONObject>;
  let api: FakeProviderApi;

  async function read(): Promise<LlmConnectionPullOutcome> {
    return await LlmConnectionPullRunner.run(CONNECTION, {
      importSpans,
      transport: api.transport,
      now: () => {
        return NOW;
      },
    });
  }

  beforeEach(() => {
    visible = [];
    connection.provider = LlmConnectionProvider.AzureOpenAI;
    connection.name = "Azure production";
    delete connection.pullState;
    delete connection.lastPullResult;

    jest
      .spyOn(LlmObservabilityConnectionService, "getConnectorSettings")
      .mockImplementation((async () => {
        return {
          provider: LlmConnectionProvider.AzureOpenAI,
          config: {
            tenantId: TENANT,
            clientId: CLIENT,
            subscriptionId: SUBSCRIPTION,
            cloud: "public",
          },
          secrets: { clientSecret: CLIENT_SECRET },
        };
      }) as never);

    connector = new AzureOpenAIConnector();

    api = createFakeProviderApi([
      {
        path: `/${TENANT}/oauth2/v2.0/token`,
        method: "POST",
        respond: (): FakeResponse => {
          return json({
            token_type: "Bearer",
            expires_in: 3599,
            access_token: "eyJhbGciOiJub25lIn0.eyJhdWQiOiJhcm0ifQ.c2ln",
          });
        },
      },
      {
        path: `/subscriptions/${SUBSCRIPTION}/providers/Microsoft.CognitiveServices/accounts`,
        respond: (): FakeResponse => {
          return json({ value: visible });
        },
      },
      {
        path: `${ACCOUNT}/providers/Microsoft.Insights/metrics`,
        respond: (): FakeResponse => {
          return json({
            value: [
              {
                name: { value: "InputTokens", localizedValue: "InputTokens" },
                unit: "Count",
                timeseries: [
                  {
                    metadatavalues: [
                      {
                        name: {
                          value: "modelname",
                          localizedValue: "ModelName",
                        },
                        value: "gpt-4o",
                      },
                    ],
                    data: [{ timeStamp: "2026-09-25T00:00:00Z", total: 500 }],
                  },
                ],
              },
            ],
          });
        },
      },
    ]);
  });

  test("the read fails as a missing role, says where to give it, and is tried again in an hour", async () => {
    const outcome: LlmConnectionPullOutcome = await read();

    expect(outcome.status).toBe("failed");
    expect(writes).toEqual([]);

    const data: JSONObject = lastRecord();

    expect(data["lastPullResult"]).toMatchObject({
      status: "failed",
      failureKind: LlmConnectionFailureKind.Permission,
    });
    expect(String(data["lastError"])).toContain(SUBSCRIPTION);
    expect(String(data["lastError"])).toContain(
      "Give the app registration the Monitoring Reader role on the subscription, or on the resource groups, that hold them.",
    );
    expect(data["nextPullAt"]).toEqual(new Date(NOW.getTime() + 60 * MINUTE));
    // Not a read that worked, and not one its reads go on from.
    expect(Object.keys(data)).not.toContain("lastSuccessfulPullAt");
    expect(Object.keys(data)).not.toContain("pullState");
    expect(JSON.stringify(data)).not.toContain(CLIENT_SECRET);
  });

  test("once the role is given, the next read brings in the last 30 days", async () => {
    await read();

    // What the failed read stored is what the next read finds.
    connection.lastPullResult = lastRecord()["lastPullResult"] as JSONObject;
    visible = [{ id: ACCOUNT, name: "foundry-east", kind: "AIServices" }];

    const outcome: LlmConnectionPullOutcome = await read();

    expect(outcome.status).toBe("success");
    expect(writes).toHaveLength(1);
    expect(writes[0]!.window).toEqual({
      startDay: new Date("2026-09-20T00:00:00Z"),
      endDay: new Date("2026-10-20T00:00:00Z"),
    });
    // A day 24 days back: never read by a read that went on from a cursor.
    expect(writes[0]!.records).toEqual([
      expect.objectContaining({
        day: new Date("2026-09-25T00:00:00Z"),
        model: "gpt-4o",
        project: "foundry-east",
        inputTokens: 500,
      }),
    ]);
    expect(
      queryValues(
        api.requestsTo(`${ACCOUNT}/providers/Microsoft.Insights/metrics`)[0]!,
        "timespan",
      ),
    ).toEqual(["2026-09-20T00:00:00.000Z/2026-10-20T00:00:00.000Z"]);
    expect(lastRecord()["lastPullResult"]).toMatchObject({
      status: "success",
      resources: 1,
      newestUsageDay: "2026-09-25T00:00:00.000Z",
      readSince: "2026-09-20T00:00:00.000Z",
    });
  });
});

/*
 * A provider read by the hour (Cursor): it plans its own window from where
 * the last read got to, can stop part way, and says what its past 7 days
 * add up to from what is stored - a read covers a few hours, not the week.
 */
describe("LlmConnectionPullRunner.run - a provider read by the hour", () => {
  const HOURLY_STATE: JSONObject = {
    windowEnd: "2026-10-19T14:00:00.000Z",
    pendingWindows: [
      { start: "2026-09-20T00:00:00.000Z", end: "2026-10-01T00:00:00.000Z" },
    ],
    settledDay: "2026-10-18T00:00:00.000Z",
    membersDay: "2026-10-19",
  };
  const PLANNED: LlmUsageWindow = {
    startDay: new Date("2026-10-19T11:00:00Z"),
    endDay: new Date("2026-10-19T15:00:00Z"),
  };
  const NEXT_STATE: JSONObject = {
    windowEnd: "2026-10-19T15:00:00.000Z",
    pendingWindows: [
      { start: "2026-10-19T11:00:00.000Z", end: "2026-10-19T12:00:00.000Z" },
      { start: "2026-09-20T00:00:00.000Z", end: "2026-10-01T00:00:00.000Z" },
    ],
    settledDay: "2026-10-18T00:00:00.000Z",
    membersDay: "2026-10-19",
  };

  let plans: Array<JSONObject>;
  let reads: Array<{
    window: LlmUsageWindow;
    options: LlmConnectorCallOptions;
  }>;
  let totals: jest.SpiedFunction<typeof LlmProviderUsageWriter.readUsageTotals>;

  function hourlyConnector(result: Partial<LlmUsageFetchResult>): LlmConnector {
    return {
      provider: LlmConnectionProvider.Cursor,
      kind: LlmConnectionKind.ProviderAccount,
      validateSettings: () => {},
      testConnection: async () => {
        throw new Error("not used");
      },
      planUsageWindow: (data: JSONObject): LlmUsageWindow => {
        plans.push(data);
        return PLANNED;
      },
      fetchUsage: async (
        _settings: LlmConnectionSettings,
        window: LlmUsageWindow,
        options: LlmConnectorCallOptions,
      ): Promise<LlmUsageFetchResult> => {
        reads.push({ window, options });
        return {
          records: [
            usageRecord({
              day: new Date("2026-10-19T14:00:00Z"),
              person: "ana@sysnetix.com",
              model: "claude-4.5-sonnet",
              inputTokens: 160,
              outputTokens: 20,
              requests: 1,
              costUsd: 0.02,
            }),
          ],
          requestCount: 200,
          warnings: [],
          bucket: "hour",
          coveredWindow: {
            startDay: new Date("2026-10-19T12:00:00Z"),
            endDay: new Date("2026-10-19T15:00:00Z"),
          },
          complete: false,
          nextState: NEXT_STATE,
          members: 40,
          activeMembers: 12,
          ...result,
        } as LlmUsageFetchResult;
      },
    } as unknown as LlmConnector;
  }

  beforeEach(() => {
    plans = [];
    reads = [];
    connection.provider = LlmConnectionProvider.Cursor;
    connection.name = "Cursor";
    connection.pullState = { ...HOURLY_STATE, junk: 1 };
    connector = hourlyConnector({});
    totals = jest
      .spyOn(LlmProviderUsageWriter, "readUsageTotals")
      .mockResolvedValue({
        inputTokens: 52000000,
        outputTokens: 1800000,
        requests: 8200,
        costUsd: 412.35,
        daysWithUsage: 6,
      });
  });

  test("it plans from where the last read got to, and writes only the hours it read, by the hour", async () => {
    const outcome: LlmConnectionPullOutcome = await run();

    expect(plans).toHaveLength(1);
    expect(plans[0]).toMatchObject({ now: NOW, backfillDays: 30 });
    expect(plans[0]!["state"]).toMatchObject(HOURLY_STATE);
    expect(reads[0]!.window).toEqual(PLANNED);
    expect(reads[0]!.options.state).toMatchObject(HOURLY_STATE);

    expect(writes).toHaveLength(1);
    expect(writes[0]!.window).toEqual({
      startDay: new Date("2026-10-19T12:00:00Z"),
      endDay: new Date("2026-10-19T15:00:00Z"),
    });
    expect((writes[0] as unknown as { bucket: string }).bucket).toBe("hour");
    expect(writes[0]!.target).toMatchObject({
      connectionName: "Cursor",
      genAiProviderName: "cursor",
      costIsEstimated: false,
    });
    expect(outcome.status).toBe("partial");
  });

  test("a read that stopped part way: partial, what is left kept, and read again in a minute", async () => {
    await run();

    expect(lastRecord()).toMatchObject({
      lastSuccessfulPullAt: NOW,
      lastError: null,
      pullState: NEXT_STATE,
      nextPullAt: new Date(NOW.getTime() + MINUTE),
    });
  });

  test("what it used is its past 7 days as stored, with the team's people", async () => {
    await run();

    expect(totals).toHaveBeenCalledTimes(1);
    expect(totals.mock.calls[0]![0]).toMatchObject({
      startTime: new Date("2026-10-13T00:00:00Z"),
      endTime: new Date(NOW.getTime() + 1),
    });
    expect(lastRecord()["lastPullResult"]).toMatchObject({
      status: "partial",
      kind: "usage",
      days: 7,
      bucket: "hour",
      hoursRead: 3,
      complete: false,
      daysWithUsage: 6,
      inputTokens: 52000000,
      outputTokens: 1800000,
      requests: 8200,
      costUsd: 412.35,
      members: 40,
      activeMembers: 12,
      requestCount: 200,
      // A day start, though the read began at noon.
      readSince: "2026-10-19T00:00:00.000Z",
      newestUsageDay: "2026-10-19T00:00:00.000Z",
    });
  });

  test("a read that finished is read again in an hour, and keeps the last count of people it did not make", async () => {
    connection.lastPullResult = {
      status: "success",
      kind: "usage",
      members: 40,
      activeMembers: 12,
      readSince: "2026-09-20T00:00:00.000Z",
    };
    connector = hourlyConnector({
      complete: true,
      members: undefined,
      activeMembers: undefined,
      nextState: { windowEnd: "2026-10-19T15:00:00.000Z" },
    });

    const outcome: LlmConnectionPullOutcome = await run();

    expect(outcome.status).toBe("success");
    const data: JSONObject = lastRecord();
    expect(data["nextPullAt"]).toEqual(new Date(NOW.getTime() + 60 * MINUTE));
    expect(data["lastPullResult"]).toMatchObject({
      status: "success",
      complete: true,
      members: 40,
      activeMembers: 12,
      readSince: "2026-09-20T00:00:00.000Z",
    });
  });

  test("a provider read by the day reads no totals back", async () => {
    connection.provider = LlmConnectionProvider.OpenAI;
    connector = usageConnector(async () => {
      return { records: [], requestCount: 1, warnings: [] };
    });

    await run();

    expect(totals).not.toHaveBeenCalled();
    const result: JSONObject = lastRecord()["lastPullResult"] as JSONObject;
    expect(Object.keys(result)).not.toContain("bucket");
    expect(Object.keys(result)).not.toContain("members");
  });
});

describe("LlmConnectionPullRunner - an hourly read's resume point and people", () => {
  test("ranges still to read, the day settled and the day people were counted are read back; anything else is dropped", () => {
    const state: JSONObject = LlmConnectionPullRunner.readPullState({
      windowEnd: "2026-10-19T15:00:00.000Z",
      pendingWindows: [
        { start: "2026-09-20T00:00:00.000Z", end: "2026-10-01T00:00:00.000Z" },
        { start: "soon", end: "2026-10-01T00:00:00.000Z" },
        { start: 5, end: "2026-10-01T00:00:00.000Z" },
        "nope",
        null,
      ],
      settledDay: "2026-10-18T00:00:00.000Z",
      membersDay: "2026-10-19",
    }) as unknown as JSONObject;

    expect(state).toEqual({
      cursor: undefined,
      windowStart: undefined,
      windowEnd: "2026-10-19T15:00:00.000Z",
      pageToken: undefined,
      nextIndex: undefined,
      pendingWindows: [
        { start: "2026-09-20T00:00:00.000Z", end: "2026-10-01T00:00:00.000Z" },
      ],
      settledDay: "2026-10-18T00:00:00.000Z",
      membersDay: "2026-10-19",
    });

    const odd: JSONObject = LlmConnectionPullRunner.readPullState({
      pendingWindows: "all of them",
      settledDay: 3,
      membersDay: "",
    }) as unknown as JSONObject;

    expect(Object.keys(odd)).not.toContain("pendingWindows");
    expect(Object.keys(odd)).not.toContain("settledDay");
    expect(Object.keys(odd)).not.toContain("membersDay");
  });

  test("a read's people: its own count, else the last one kept, never a made-up number", () => {
    const fetched: LlmUsageFetchResult = {
      records: [],
      requestCount: 0,
      warnings: [],
    };

    expect(
      LlmConnectionPullRunner.getUsageMembers({
        previous: { members: 9, activeMembers: 3 },
        fetched: { ...fetched, members: 40.4, activeMembers: 12 },
      }),
    ).toEqual({ members: 40, activeMembers: 12 });
    expect(
      LlmConnectionPullRunner.getUsageMembers({
        previous: { members: 9, activeMembers: 3 },
        fetched: { ...fetched, members: 40 },
      }),
    ).toEqual({ members: 40, activeMembers: undefined });
    expect(
      LlmConnectionPullRunner.getUsageMembers({
        previous: { members: 9, activeMembers: 3 },
        fetched,
      }),
    ).toEqual({ members: 9, activeMembers: 3 });
    expect(
      LlmConnectionPullRunner.getUsageMembers({
        previous: { members: "many", activeMembers: -1 },
        fetched,
      }),
    ).toEqual({ members: undefined, activeMembers: undefined });
    expect(
      LlmConnectionPullRunner.getUsageMembers({ previous: null, fetched }),
    ).toEqual({ members: undefined, activeMembers: undefined });
  });

  test("read since is a day start, for a read by the hour that began mid-day", () => {
    expect(
      LlmConnectionPullRunner.getUsageCoverage({
        previous: undefined,
        window: {
          startDay: new Date("2026-10-04T15:00:00Z"),
          endDay: new Date("2026-10-19T15:00:00Z"),
        },
        records: [],
      }).readSince,
    ).toBe("2026-10-04T00:00:00.000Z");
  });
});
