import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Span from "Common/Models/AnalyticsModels/Span";
import Metric from "Common/Models/AnalyticsModels/Metric";
import LlmCostBudget from "Common/Models/DatabaseModels/LlmCostBudget";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { ClickHouseSettings } from "Common/Server/Services/AnalyticsDatabaseService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import LlmBudgetSpendSource from "Common/Types/LlmObservability/LlmBudgetSpendSource";
import { LlmCallKind } from "Common/Types/Telemetry/LlmCallKind";
import type { SpyInstance } from "jest-mock";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * #12262: a project's cost budgets from one read of its day, against a
 * real ClickHouse, under both of its query analyzers.
 *
 * The sweep once read each budget's spend on its own: two reads per budget,
 * every 15 minutes, each re-counting the day's AI calls. It now reads a
 * project's day once, by service, provider and model, and each budget keeps
 * the rows of its scope (LlmCostBudgetEvaluator.evaluateProjectBudgets).
 * The unit suites pin the SQL and the fold; what they cannot show is that
 * the figure a budget takes from the project's rows is the one its own
 * read makes, on data ClickHouse counts:
 *
 *   - each model call once: an agent run's cost that its calls (made by
 *     another service) repeat, a framework's span around the SDK's own;
 *   - each service from the signal it sends: calls where they report a
 *     cost, else its cost metrics, never both;
 *   - a provider under every spelling it was stored or sent as, on the
 *     calls and on either metric key; a model under the first model key a
 *     point carries;
 *   - a cumulative counter's growth in the day, from a session that started
 *     before it and one that restarted in it; a delta's sum;
 *   - nothing before the day, nothing of another project.
 *
 * Every budget's spend is read both ways and compared; each figure is also
 * worked out below by hand. And a project's fifteen budgets cost two reads.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18127:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18127 \
 *     npx jest Tests/Telemetry/LlmCostBudgetProjectReadClickhouse.test.ts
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
import MetricService from "Common/Server/Services/MetricService";
import LlmCostBudgetService from "Common/Server/Services/LlmCostBudgetService";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import LlmCostBudgetEvaluator, {
  LlmProjectSpendRows,
  LlmResolvedSpend,
} from "Common/Server/Utils/Telemetry/LlmCostBudgetEvaluator";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(120000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `llm_budget_project_read_test_${process.pid}_${Date.now()}`;

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;

// Today, UTC: the day the budgets count, and the sweep's time in it.
const DAY_START: Date = LlmCostBudgetEvaluator.getUtcDayStart(new Date());
const EVALUATED_AT: Date = new Date(DAY_START.getTime() + 20 * HOUR);

function inDay(offset: number): number {
  return DAY_START.getTime() + offset;
}

const retentionDate: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
).substring(0, 10);

const PROJECT: ObjectID = new ObjectID("8840000000000000000000a1");
const OTHER_PROJECT: ObjectID = new ObjectID("8840000000000000000000a2");

// Apps that send AI calls.
const CHECKOUT: ObjectID = new ObjectID("8840000000000000000000b1");
const CHAT: ObjectID = new ObjectID("8840000000000000000000b2");
const AGENT_APP: ObjectID = new ObjectID("8840000000000000000000b3");
const TOOL_APP: ObjectID = new ObjectID("8840000000000000000000b4");
const WRAPPED_APP: ObjectID = new ObjectID("8840000000000000000000b5");
// Calls without a price, and a cost metric that has one.
const SEARCH: ObjectID = new ObjectID("8840000000000000000000b6");
// Tools that send only metrics.
const CLAUDE_CODE: ObjectID = new ObjectID("8840000000000000000000b7");
const CODEX: ObjectID = new ObjectID("8840000000000000000000b8");
const AZURE_TOOL: ObjectID = new ObjectID("8840000000000000000000b9");

interface CallFixture {
  projectId?: ObjectID | undefined;
  serviceId: ObjectID;
  trace: string;
  span: string;
  parentSpan?: string | undefined;
  at: number;
  durationMs?: number | undefined;
  kind?: LlmCallKind | undefined;
  system: string;
  model: string;
  inputTokens?: number | undefined;
  cost?: number | undefined;
}

function callRow(fixture: CallFixture): JSONObject {
  const start: Date = new Date(fixture.at);
  const durationMs: number = fixture.durationMs ?? 1200;
  const end: Date = new Date(fixture.at + durationMs);

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: (fixture.projectId || PROJECT).toString(),
    primaryEntityId: fixture.serviceId.toString(),
    primaryEntityType: "Service",
    startTime: OneUptimeDate.toClickhouseDateTime(start),
    endTime: OneUptimeDate.toClickhouseDateTime(end),
    startTimeUnixNano: String(start.getTime() * 1000000),
    endTimeUnixNano: String(end.getTime() * 1000000),
    durationUnixNano: String(durationMs * 1000000),
    traceId: fixture.trace.padEnd(32, "0"),
    spanId: fixture.span.padEnd(16, "0"),
    parentSpanId: fixture.parentSpan ? fixture.parentSpan.padEnd(16, "0") : "",
    name: `chat ${fixture.model}`,
    kind: "SPAN_KIND_CLIENT",
    statusCode: 1,
    statusMessage: "",
    attributes: {},
    attributeKeys: [],
    events: "[]",
    isLlmSpan: true,
    llmSystem: fixture.system,
    llmOperation: fixture.kind === LlmCallKind.Agent ? "invoke_agent" : "chat",
    llmRequestModel: fixture.model,
    llmInputTokens: fixture.inputTokens || 0,
    llmOutputTokens: 0,
    llmTotalTokens: fixture.inputTokens || 0,
    llmCost: fixture.cost || 0,
    llmConversationId: "",
    llmUserEmail: "",
    llmUserId: "",
    llmTeam: "",
    llmCallKind: fixture.kind || LlmCallKind.Answer,
    llmIssues: [],
    llmUserMessagePreview: "",
    retentionDate: retentionDate,
  };
}

interface MetricFixture {
  projectId?: ObjectID | undefined;
  serviceId: ObjectID;
  name: string;
  value: number;
  at: number;
  // "Delta" unless named; a cumulative point carries its series' start.
  temporality?: "Cumulative" | "Delta" | undefined;
  startedAt?: number | undefined;
  attributes?: Record<string, string> | undefined;
}

function metricRow(fixture: MetricFixture): JSONObject {
  const at: Date = new Date(fixture.at);
  const attributes: Record<string, string> = fixture.attributes || {};

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: (fixture.projectId || PROJECT).toString(),
    primaryEntityId: fixture.serviceId.toString(),
    primaryEntityType: "Service",
    name: fixture.name,
    time: OneUptimeDate.toClickhouseDateTime(at),
    timeUnixNano: String(at.getTime() * 1000000),
    metricPointType: "Sum",
    aggregationTemporality: fixture.temporality || "Delta",
    isMonotonic: true,
    attributes: attributes,
    attributeKeys: Object.keys(attributes),
    value: fixture.value,
    startTime:
      fixture.startedAt !== undefined
        ? OneUptimeDate.toClickhouseDateTime(new Date(fixture.startedAt))
        : null,
    startTimeUnixNano:
      fixture.startedAt !== undefined
        ? String(fixture.startedAt * 1000000)
        : null,
    retentionDate: retentionDate,
  };
}

/*
 * THE PROJECT'S AI CALLS, each model call counted once:
 *
 *   checkout:  OpenAI, as stored now and under the older spelling: gpt-4o
 *              $0.30 and $0.10, gpt-4o-mini $0.05                  = $0.45
 *   chat:      Azure OpenAI under both spellings, gpt-4o $0.20 + $0.025
 *                                                                  = $0.225
 *   agent app: an agent run on Anthropic ($0.05), whose two calls were made
 *              by the tool app: its cost is theirs, left out       = $0
 *   tool app:  the run's two calls, $0.02 + $0.03                  = $0.05
 *   wrapped:   a framework's span around the SDK's, both $0.04     = $0.04
 *   search:    a call on Anthropic's claude-haiku with tokens and no price
 *
 * A call before the day and another project's call are never counted.
 */
const calls: Array<CallFixture> = [
  {
    serviceId: CHECKOUT,
    trace: "e101",
    span: "e101",
    at: inDay(2 * HOUR),
    system: "openai",
    model: "gpt-4o",
    cost: 0.3,
  },
  {
    serviceId: CHECKOUT,
    trace: "e102",
    span: "e102",
    at: inDay(3 * HOUR),
    system: "OpenAI",
    model: "gpt-4o",
    cost: 0.1,
  },
  {
    serviceId: CHECKOUT,
    trace: "e103",
    span: "e103",
    at: inDay(4 * HOUR),
    system: "openai",
    model: "gpt-4o-mini",
    cost: 0.05,
  },
  {
    serviceId: CHAT,
    trace: "e104",
    span: "e104",
    at: inDay(5 * HOUR),
    system: "azure.ai.openai",
    model: "gpt-4o",
    cost: 0.2,
  },
  {
    serviceId: CHAT,
    trace: "e105",
    span: "e105",
    at: inDay(6 * HOUR),
    system: "az.ai.openai",
    model: "gpt-4o",
    cost: 0.025,
  },
  {
    serviceId: AGENT_APP,
    trace: "e2",
    span: "e201",
    at: inDay(7 * HOUR),
    durationMs: 10 * SECOND,
    kind: LlmCallKind.Agent,
    system: "anthropic",
    model: "claude-sonnet-4",
    cost: 0.05,
  },
  {
    serviceId: TOOL_APP,
    trace: "e2",
    span: "e202",
    parentSpan: "e201",
    at: inDay(7 * HOUR + SECOND),
    system: "anthropic",
    model: "claude-sonnet-4",
    cost: 0.02,
  },
  {
    serviceId: TOOL_APP,
    trace: "e2",
    span: "e203",
    parentSpan: "e201",
    at: inDay(7 * HOUR + 3 * SECOND),
    system: "anthropic",
    model: "claude-sonnet-4",
    cost: 0.03,
  },
  {
    serviceId: WRAPPED_APP,
    trace: "e3",
    span: "e301",
    at: inDay(8 * HOUR),
    system: "openai",
    model: "gpt-4o",
    cost: 0.04,
  },
  {
    serviceId: WRAPPED_APP,
    trace: "e3",
    span: "e302",
    parentSpan: "e301",
    at: inDay(8 * HOUR + 100),
    system: "openai",
    model: "gpt-4o",
    cost: 0.04,
  },
  {
    serviceId: SEARCH,
    trace: "e106",
    span: "e106",
    at: inDay(9 * HOUR),
    system: "anthropic",
    model: "claude-haiku",
    inputTokens: 1000,
  },
  // Before the day.
  {
    serviceId: CHECKOUT,
    trace: "e107",
    span: "e107",
    at: inDay(-2 * HOUR),
    system: "openai",
    model: "gpt-4o",
    cost: 9,
  },
  // Another project's.
  {
    projectId: OTHER_PROJECT,
    serviceId: CHECKOUT,
    trace: "e108",
    span: "e108",
    at: inDay(2 * HOUR),
    system: "openai",
    model: "gpt-4o",
    cost: 100,
  },
];

const CLAUDE_SONNET: Record<string, string> = {
  "user.email": "ana@example.com",
  "session.id": "s1",
  model: "claude-sonnet-4",
};

const CLAUDE_OPUS: Record<string, string> = {
  "user.email": "ben@example.com",
  "session.id": "s2",
  model: "claude-opus-4",
};

/*
 * THE PROJECT'S USAGE METRICS:
 *
 *   checkout:    its own cost metric, $0.33 - its calls report a cost, so
 *                they count instead
 *   search:      its cost metric on Anthropic (gen_ai.provider.name),
 *                claude-haiku, $0.07 + $0.08                       = $0.15
 *   Claude Code: a session on claude-sonnet-4 that started before the day,
 *                2.0 -> 2.5 -> 3.5 in it: grew by $1.50; a session on
 *                claude-opus-4 that started in it and restarted:
 *                0.4 -> 1.0 -> 0.3 -> 0.6: $1.60; and a point whose model
 *                is in resource.model, $0.25                       = $3.35
 *   Codex:       1,250,000 millionths of a USD in the day, as many
 *                before it                                         = $1.25
 *   Azure tool:  a cost metric naming Azure OpenAI on both provider keys,
 *                each its own spelling, gpt-4o, $0.50: once        = $0.50
 */
const metrics: Array<MetricFixture> = [
  {
    serviceId: CHECKOUT,
    name: "gen_ai.client.cost",
    value: 0.33,
    at: inDay(2 * HOUR),
    attributes: {
      "gen_ai.system": "openai",
      "gen_ai.request.model": "gpt-4o",
    },
  },
  {
    serviceId: SEARCH,
    name: "gen_ai.client.cost",
    value: 0.07,
    at: inDay(9 * HOUR),
    attributes: {
      "gen_ai.provider.name": "anthropic",
      "gen_ai.request.model": "claude-haiku",
    },
  },
  {
    serviceId: SEARCH,
    name: "gen_ai.client.cost",
    value: 0.08,
    at: inDay(10 * HOUR),
    attributes: {
      "gen_ai.provider.name": "anthropic",
      "gen_ai.request.model": "claude-haiku",
    },
  },
  ...[
    { value: 1, at: inDay(-30 * MINUTE) },
    { value: 2, at: inDay(HOUR) },
    { value: 2.5, at: inDay(2 * HOUR) },
    { value: 3.5, at: inDay(3 * HOUR) },
  ].map((point: { value: number; at: number }): MetricFixture => {
    return {
      serviceId: CLAUDE_CODE,
      name: "claude_code.cost.usage",
      value: point.value,
      at: point.at,
      temporality: "Cumulative",
      startedAt: inDay(-HOUR),
      attributes: CLAUDE_SONNET,
    };
  }),
  ...[0.4, 1, 0.3, 0.6].map((value: number, index: number): MetricFixture => {
    return {
      serviceId: CLAUDE_CODE,
      name: "claude_code.cost.usage",
      value: value,
      at: inDay(3 * HOUR + index * MINUTE),
      temporality: "Cumulative",
      startedAt: inDay(3 * HOUR - MINUTE),
      attributes: CLAUDE_OPUS,
    };
  }),
  {
    serviceId: CLAUDE_CODE,
    name: "claude_code.cost.usage",
    value: 0.25,
    at: inDay(4 * HOUR),
    attributes: { "resource.model": "claude-sonnet-4" },
  },
  {
    serviceId: CLAUDE_CODE,
    name: "claude_code.token.usage",
    value: 1000,
    at: inDay(4 * HOUR),
    attributes: { ...CLAUDE_SONNET, type: "input" },
  },
  {
    serviceId: CODEX,
    name: "codex.turn.cost_microusd",
    value: 1250000,
    at: inDay(5 * HOUR),
  },
  // Before the day.
  {
    serviceId: CODEX,
    name: "codex.turn.cost_microusd",
    value: 1250000,
    at: inDay(-HOUR),
  },
  {
    serviceId: AZURE_TOOL,
    name: "gen_ai.client.cost",
    value: 0.5,
    at: inDay(6 * HOUR),
    attributes: {
      "gen_ai.system": "az.ai.openai",
      "gen_ai.provider.name": "azure.ai.openai",
      "gen_ai.request.model": "gpt-4o",
    },
  },
  // Another project's.
  {
    projectId: OTHER_PROJECT,
    serviceId: CLAUDE_CODE,
    name: "claude_code.cost.usage",
    value: 50,
    at: inDay(2 * HOUR),
    attributes: CLAUDE_SONNET,
  },
];

// Each budget of the project, and the spend worked out above.
const BUDGETS: Array<{
  name: string;
  scope: Partial<LlmCostBudget>;
  spend: number;
  source: string;
}> = [
  // Calls 0.45 + 0.225 + 0.05 + 0.04; metrics 0.15 + 3.35 + 1.25 + 0.50.
  { name: "unscoped", scope: {}, spend: 6.015, source: "both" },
  {
    name: "checkout",
    scope: { serviceId: CHECKOUT },
    spend: 0.45,
    source: "spans",
  },
  // The run's cost is its calls', made by the tool app.
  {
    name: "the agent app",
    scope: { serviceId: AGENT_APP },
    spend: 0,
    source: "none",
  },
  {
    name: "the tool app",
    scope: { serviceId: TOOL_APP },
    spend: 0.05,
    source: "spans",
  },
  {
    name: "search",
    scope: { serviceId: SEARCH },
    spend: 0.15,
    source: "metrics",
  },
  {
    name: "Claude Code",
    scope: { serviceId: CLAUDE_CODE },
    spend: 3.35,
    source: "metrics",
  },
  // Checkout's and the wrapped app's calls; checkout's cost metric not again.
  {
    name: "OpenAI",
    scope: { llmSystem: "openai" },
    spend: 0.49,
    source: "spans",
  },
  {
    name: "Azure OpenAI",
    scope: { llmSystem: "azure.ai.openai" },
    spend: 0.725,
    source: "both",
  },
  // A budget that names the provider by an older spelling.
  {
    name: "az.ai.openai",
    scope: { llmSystem: "az.ai.openai" },
    spend: 0.725,
    source: "both",
  },
  // The tool app's calls, and search's metric by gen_ai.provider.name.
  {
    name: "Anthropic",
    scope: { llmSystem: "anthropic" },
    spend: 0.2,
    source: "both",
  },
  // 0.40 + 0.225 + 0.04, and the Azure tool's 0.50.
  {
    name: "gpt-4o",
    scope: { llmModel: "gpt-4o" },
    spend: 1.165,
    source: "both",
  },
  // The tool app's 0.05; Claude Code's 1.50 + 0.25 (model and resource.model).
  {
    name: "claude-sonnet-4",
    scope: { llmModel: "claude-sonnet-4" },
    spend: 1.8,
    source: "both",
  },
  {
    name: "Claude Code on claude-opus-4",
    scope: { serviceId: CLAUDE_CODE, llmModel: "claude-opus-4" },
    spend: 1.6,
    source: "metrics",
  },
  {
    name: "search on Anthropic's claude-haiku",
    scope: {
      serviceId: SEARCH,
      llmSystem: "anthropic",
      llmModel: "claude-haiku",
    },
    spend: 0.15,
    source: "metrics",
  },
  {
    name: "a model nobody called",
    scope: { llmModel: "gpt-5" },
    spend: 0,
    source: "none",
  },
];

function budgetOf(item: {
  name: string;
  scope: Partial<LlmCostBudget>;
}): LlmCostBudget {
  const budget: LlmCostBudget = new LlmCostBudget();
  budget.id = ObjectID.generate();
  budget.projectId = PROJECT;
  budget.name = item.name;
  budget.dailyBudgetInUSD = 10;
  budget.spendSource = LlmBudgetSpendSource.Calls;

  return Object.assign(budget, item.scope);
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
): Promise<void> {
  const model: AnalyticsBaseModel = new modelType();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: clickhouse,
    });

  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

async function readJson<T>(
  client: ClickhouseClient,
  query: string,
): Promise<Array<T>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: query,
    format: "JSONEachRow",
  });

  return (await result.json()) as Array<T>;
}

type WiredService = {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
};

interface Connection {
  name: string;
  database: ClickhouseDatabase;
  client: ClickhouseClient;
}

integration(
  "a project's cost budgets from one read of its day (#12262)",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    const connections: Array<Connection> = [];
    const originals: Array<{ service: WiredService; saved: WiredService }> = [];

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

      for (const modelType of [Span, Metric]) {
        await createTable(
          client,
          clickhouse,
          modelType as unknown as { new (): AnalyticsBaseModel },
        );
      }

      connections.push({
        name: "the current analyzer",
        database: clickhouse,
        client: client,
      });

      const [setting] = await readJson<{ name: string }>(
        client,
        "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
      );

      if (setting) {
        const olderOptions: ClickHouseClientConfigOptions = {
          ...options,
          clickhouse_settings: { [setting.name]: 0 } as ClickHouseSettings,
        };
        const olderDatabase: ClickhouseDatabase = new ClickhouseDatabase(
          olderOptions,
        );

        connections.push({
          name: "the older analyzer",
          database: olderDatabase,
          client: await olderDatabase.connect(olderOptions),
        });
      }

      for (const service of [SpanService, MetricService]) {
        const wired: WiredService = service as unknown as WiredService;

        originals.push({
          service: wired,
          saved: {
            database: wired.database,
            databaseClient: wired.databaseClient,
            ingestDatabase: wired.ingestDatabase,
            ingestDatabaseClient: wired.ingestDatabaseClient,
          },
        });

        wired.database = clickhouse;
        wired.databaseClient = client;
        wired.ingestDatabase = clickhouse;
        wired.ingestDatabaseClient = client;
      }

      await SpanService.insertJsonRows(calls.map(callRow), {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });
      await MetricService.insertJsonRows(metrics.map(metricRow), {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });
    });

    afterAll(async (): Promise<void> => {
      for (const original of originals) {
        Object.assign(original.service, original.saved);
      }

      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      }

      for (const connection of connections) {
        await connection.database.disconnect();
      }
    });

    test("the server knows the older analyzer, so both are run", () => {
      expect(
        connections.map((connection: Connection): string => {
          return connection.name;
        }),
      ).toEqual(["the current analyzer", "the older analyzer"]);
    });

    describe.each([
      ["the current analyzer", 0],
      ["the older analyzer (enable_analyzer = 0)", 1],
    ])("through %s", (_name: string, position: number) => {
      beforeAll((): void => {
        const connection: Connection = connections[position]!;

        for (const service of [SpanService, MetricService]) {
          const wired: WiredService = service as unknown as WiredService;
          wired.database = connection.database;
          wired.databaseClient = connection.client;
        }
      });

      afterEach((): void => {
        jest.restoreAllMocks();
      });

      test("each budget's spend from the project's rows is its own read's, and the figure worked out by hand", async () => {
        const rows: LlmProjectSpendRows | null =
          await LlmCostBudgetEvaluator.readProjectSpendRows({
            projectId: PROJECT,
            dayStart: DAY_START,
            now: EVALUATED_AT,
          });

        expect(rows).not.toBeNull();

        for (const item of BUDGETS) {
          const budget: LlmCostBudget = budgetOf(item);
          const own: LlmResolvedSpend =
            await LlmCostBudgetEvaluator.resolveSpend({
              budget: budget,
              dayStart: DAY_START,
              now: EVALUATED_AT,
            });
          const fromRows: LlmResolvedSpend =
            LlmCostBudgetEvaluator.resolveSpendFromRows({
              budget: budget,
              rows: rows!,
            });

          // The same figure both ways...
          expect({ name: item.name, source: fromRows.source }).toEqual({
            name: item.name,
            source: own.source,
          });
          expect(fromRows.spendInUSD).toBeCloseTo(own.spendInUSD, 9);
          // ...and the one worked out above.
          expect({ name: item.name, source: own.source }).toEqual({
            name: item.name,
            source: item.source,
          });
          expect(own.spendInUSD).toBeCloseTo(item.spend, 9);
        }
      });

      test("a project's fifteen budgets cost two reads, and each is stamped with its own read's figure", async () => {
        const budgets: Array<LlmCostBudget> = BUDGETS.map(budgetOf);
        const spanReads: SpyInstance<typeof SpanService.executeQuery> =
          jest.spyOn(SpanService, "executeQuery");
        const metricReads: SpyInstance<typeof MetricService.executeQuery> =
          jest.spyOn(MetricService, "executeQuery");
        // The budget rows and the budget metrics' points are not this suite's.
        const stamps: SpyInstance<typeof LlmCostBudgetService.updateOneById> =
          jest
            .spyOn(LlmCostBudgetService, "updateOneById")
            .mockResolvedValue(undefined as never);
        jest
          .spyOn(MetricService, "insertJsonRows")
          .mockResolvedValue(undefined as never);
        jest
          .spyOn(TelemetryUtil, "indexMetricNameServiceNameMap")
          .mockResolvedValue(undefined as never);

        await LlmCostBudgetEvaluator.evaluateProjectBudgets({
          budgets: budgets,
          now: EVALUATED_AT,
        });

        expect(spanReads).toHaveBeenCalledTimes(1);
        expect(metricReads).toHaveBeenCalledTimes(1);
        expect(stamps).toHaveBeenCalledTimes(BUDGETS.length);

        for (const call of stamps.mock.calls) {
          const update: { id: ObjectID; data: Record<string, unknown> } =
            call[0] as unknown as {
              id: ObjectID;
              data: Record<string, unknown>;
            };
          const index: number = budgets.findIndex(
            (budget: LlmCostBudget): boolean => {
              return budget.id!.toString() === update.id.toString();
            },
          );

          expect(index).toBeGreaterThanOrEqual(0);
          expect(update.data["currentDaySpendInUSD"]).toBeCloseTo(
            BUDGETS[index]!.spend,
            9,
          );
          expect(update.data["spendLastEvaluatedAt"]).toEqual(EVALUATED_AT);
        }
      });

      test("the day's reads by service, provider and model are as many rows as the scopes it holds", async () => {
        const rows: LlmProjectSpendRows | null =
          await LlmCostBudgetEvaluator.readProjectSpendRows({
            projectId: PROJECT,
            dayStart: DAY_START,
            now: EVALUATED_AT,
          });

        // Checkout's three scopes, chat's two spellings, the agent app, the tool app, the wrapped app, search.
        expect(rows!.calls).toHaveLength(9);
        expect(
          rows!.calls
            .map(
              (row: {
                service: string;
                llmSystem: string;
                llmModel: string;
                costUsd: number;
              }): string => {
                return `${row.service.slice(-2)} ${row.llmSystem} ${row.llmModel} ${Math.round(row.costUsd * 1000) / 1000}`;
              },
            )
            .sort(),
        ).toEqual(
          [
            "b1 openai gpt-4o 0.3",
            "b1 OpenAI gpt-4o 0.1",
            "b1 openai gpt-4o-mini 0.05",
            "b2 azure.ai.openai gpt-4o 0.2",
            "b2 az.ai.openai gpt-4o 0.025",
            "b3 anthropic claude-sonnet-4 0",
            "b4 anthropic claude-sonnet-4 0.05",
            "b5 openai gpt-4o 0.04",
            "b6 anthropic claude-haiku 0",
          ].sort(),
        );
      });
    });
  },
);

describe("a project's cost budgets ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
