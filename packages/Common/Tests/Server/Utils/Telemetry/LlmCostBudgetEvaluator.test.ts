import LlmCostBudget from "../../../../Models/DatabaseModels/LlmCostBudget";
import { MetricPointType } from "../../../../Models/AnalyticsModels/Metric";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import LlmBudgetSpendSource from "../../../../Types/LlmObservability/LlmBudgetSpendSource";
import ObjectID from "../../../../Types/ObjectID";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import { LlmUsageDimension } from "../../../../Types/Telemetry/LlmUsageApi";
import LlmCostBudgetEvaluator, {
  LLM_BUDGET_ID_ATTRIBUTE,
  LLM_BUDGET_MODEL_ATTRIBUTE,
  LLM_BUDGET_NAME_ATTRIBUTE,
  LLM_BUDGET_PERCENT_METRIC_NAME,
  LLM_BUDGET_PROVIDER_ATTRIBUTE,
  LLM_BUDGET_SERVICE_ID_ATTRIBUTE,
  LLM_BUDGET_SPEND_METRIC_NAME,
  LlmProjectSpendRows,
  LlmResolvedSpend,
} from "../../../../Server/Utils/Telemetry/LlmCostBudgetEvaluator";
import LlmUsageReader, {
  LLM_USAGE_MAX_ROWS,
  LlmUsageReadQuery,
} from "../../../../Server/Utils/Telemetry/LlmUsageReader";
import LlmMetricUsageReader from "../../../../Server/Utils/Telemetry/LlmMetricUsageReader";
import LlmProviderSpend from "../../../../Server/Utils/LlmObservability/LlmProviderSpend";
import { getLlmProviderStoredValues } from "../../../../Types/Telemetry/LlmProviders";
import {
  SeededRandom,
  seededRandom,
  shuffled,
} from "../../../Helpers/SeededRandom";
import LlmCostBudgetService from "../../../../Server/Services/LlmCostBudgetService";
import MetricService from "../../../../Server/Services/MetricService";
import SpanService from "../../../../Server/Services/SpanService";
import TelemetryUtil from "../../../../Server/Utils/Telemetry/Telemetry";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
/*
 * `jest` deliberately comes from the global scope, not @jest/globals — the
 * imported value would shadow the global `jest` NAMESPACE and break the
 * `jest.Mock` type annotations below (house convention, see
 * Tests/UI/Components/Workflow/ModelSchema.test.ts).
 */
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * A budget's spend is what the Usage tab counts for the same scope
 * (LlmUsageReader): one read of the AI calls and one of the usage metrics,
 * each service counted from the signal it sends. These tests answer the two
 * reads as ClickHouse would - one total row per service - and pin what the
 * budget makes of them: an app's calls, a coding tool's metrics beside
 * them, an app that sends both counted once, and a failed read that fails
 * the evaluation rather than reading as nothing spent.
 */

jest.mock("../../../../Server/Services/SpanService", () => {
  return {
    __esModule: true,
    default: {
      // The AI calls' read (LlmUsageReader.buildSpanStatement).
      executeQuery: jest.fn(),
    },
  };
});

jest.mock("../../../../Server/Services/MetricService", () => {
  return {
    __esModule: true,
    default: {
      insertJsonRows: jest.fn(),
      // The usage metrics' read (LlmMetricUsageReader.buildStatement).
      executeQuery: jest.fn(),
    },
  };
});

jest.mock("../../../../Server/Services/LlmCostBudgetService", () => {
  return {
    __esModule: true,
    default: {
      // The enabled budgets, a page at a time (loadEnabledBudgets).
      forEachBatchByKeyset: jest.fn(),
      updateOneById: jest.fn(),
    },
  };
});

jest.mock("../../../../Server/Utils/Telemetry/Telemetry", () => {
  return {
    __esModule: true,
    default: {
      indexMetricNameServiceNameMap: jest.fn(),
    },
  };
});

type MockedFn = jest.Mock;

const mockedSpanService: { executeQuery: MockedFn } =
  SpanService as unknown as {
    executeQuery: MockedFn;
  };

const mockedMetricService: {
  insertJsonRows: MockedFn;
  executeQuery: MockedFn;
} = MetricService as unknown as {
  insertJsonRows: MockedFn;
  executeQuery: MockedFn;
};

const mockedBudgetService: {
  forEachBatchByKeyset: MockedFn;
  updateOneById: MockedFn;
} = LlmCostBudgetService as unknown as {
  forEachBatchByKeyset: MockedFn;
  updateOneById: MockedFn;
};

// The budget table as the keyset read pages through it, `pageSize` at a time.
function mockEnabledBudgets(
  budgets: Array<LlmCostBudget>,
  pageSize: number = 1000,
): void {
  mockedBudgetService.forEachBatchByKeyset.mockImplementation((async (options: {
    onBatch: (batch: Array<LlmCostBudget>) => Promise<void>;
  }): Promise<number> => {
    for (let start: number = 0; start < budgets.length; start += pageSize) {
      await options.onBatch(budgets.slice(start, start + pageSize));
    }

    return budgets.length;
  }) as never);
}

const mockedTelemetryUtil: { indexMetricNameServiceNameMap: MockedFn } =
  TelemetryUtil as unknown as {
    indexMetricNameServiceNameMap: MockedFn;
  };

// The services the reads answer for: an app, and the coding tools.
const APP: string = "a1000000000000000000000000000001";
const CLAUDE_CODE: string = "a1000000000000000000000000000002";
const CODEX: string = "a1000000000000000000000000000003";

interface SpanTotal {
  service: string;
  calls?: number;
  inputTokens?: number;
  outputTokens?: number;
  costUsd?: number;
}

interface MetricTotal {
  service: string;
  // Claude Code's cost counter unless said.
  metric?: string;
  tokenType?: string;
  value: number;
}

function answer(data: Array<JSONObject>): unknown {
  return {
    json: async (): Promise<{ data: Array<JSONObject> }> => {
      return { data: data };
    },
  };
}

// What ClickHouse answers the AI calls' read: one total row per service.
function mockSpanTotals(rows: Array<SpanTotal>): void {
  mockedSpanService.executeQuery.mockResolvedValue(
    answer(
      rows.map((row: SpanTotal): JSONObject => {
        return {
          serviceKey: row.service,
          groupKey: "",
          calls: row.calls ?? 1,
          erroredCalls: 0,
          inputTokens: row.inputTokens ?? 0,
          outputTokens: row.outputTokens ?? 0,
          totalTokens: (row.inputTokens ?? 0) + (row.outputTokens ?? 0),
          costUsd: row.costUsd ?? 0,
        };
      }),
    ) as never,
  );
}

// What ClickHouse answers the usage metrics' read: one row per metric and service.
function mockMetricTotals(rows: Array<MetricTotal>): void {
  mockedMetricService.executeQuery.mockResolvedValue(
    answer(
      rows.map((row: MetricTotal): JSONObject => {
        return {
          metric: row.metric || "claude_code.cost.usage",
          serviceKey: row.service,
          groupKey: "",
          groupAttribute: "",
          tokenType: row.tokenType || "",
          value: row.value,
        };
      }),
    ) as never,
  );
}

function spanStatement(): Statement {
  return mockedSpanService.executeQuery.mock.calls[0]![0] as Statement;
}

function metricStatement(): Statement {
  return mockedMetricService.executeQuery.mock.calls[0]![0] as Statement;
}

function values(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params);
}

// 2026-08-22 14:30:00 UTC — an arbitrary mid-day instant.
const NOW: Date = new Date(Date.UTC(2026, 7, 22, 14, 30, 0));

function makeBudget(overrides?: Partial<LlmCostBudget>): LlmCostBudget {
  const budget: LlmCostBudget = new LlmCostBudget();
  budget.id = ObjectID.generate();
  budget.projectId = ObjectID.generate();
  budget.name = "Prod LLM budget";
  budget.dailyBudgetInUSD = 100;

  return Object.assign(budget, overrides);
}

// A project id that sorts at `rank` among the projects a test makes.
function projectRanked(rank: number): ObjectID {
  return new ObjectID(`c${String(rank).padStart(31, "0")}`);
}

// The budgets whose spend was stamped, in the order they were.
function stampedBudgetIds(): Array<string> {
  return mockedBudgetService.updateOneById.mock.calls.map(
    (call: Array<unknown>): string => {
      return (call[0] as { id: ObjectID }).id.toString();
    },
  );
}

describe("LlmCostBudgetEvaluator.computePercentUsed", () => {
  test("computes percent of budget", () => {
    expect(
      LlmCostBudgetEvaluator.computePercentUsed({
        spendInUSD: 82,
        dailyBudgetInUSD: 100,
      }),
    ).toBe(82);
  });

  test("supports values past 100%", () => {
    expect(
      LlmCostBudgetEvaluator.computePercentUsed({
        spendInUSD: 250,
        dailyBudgetInUSD: 100,
      }),
    ).toBe(250);
  });

  test("rounds to two decimal places — no float noise into monitors", () => {
    expect(
      LlmCostBudgetEvaluator.computePercentUsed({
        spendInUSD: 1 / 3,
        dailyBudgetInUSD: 100,
      }),
    ).toBe(0.33);
  });

  test.each([
    ["zero budget", { spendInUSD: 100, dailyBudgetInUSD: 0 }],
    ["negative budget", { spendInUSD: 100, dailyBudgetInUSD: -10 }],
    ["NaN budget", { spendInUSD: 100, dailyBudgetInUSD: NaN }],
    ["Infinity budget", { spendInUSD: 100, dailyBudgetInUSD: Infinity }],
    ["negative spend", { spendInUSD: -1, dailyBudgetInUSD: 100 }],
    ["NaN spend", { spendInUSD: NaN, dailyBudgetInUSD: 100 }],
  ])(
    "%s yields 0 — never NaN/Infinity into a metric series",
    (_label: string, input: Record<string, number>) => {
      expect(
        LlmCostBudgetEvaluator.computePercentUsed(
          input as { spendInUSD: number; dailyBudgetInUSD: number },
        ),
      ).toBe(0);
    },
  );

  test("zero spend is 0%", () => {
    expect(
      LlmCostBudgetEvaluator.computePercentUsed({
        spendInUSD: 0,
        dailyBudgetInUSD: 100,
      }),
    ).toBe(0);
  });
});

describe("LlmCostBudgetEvaluator.getUtcDayStart", () => {
  test("returns midnight UTC of the same day", () => {
    expect(LlmCostBudgetEvaluator.getUtcDayStart(NOW).toISOString()).toBe(
      "2026-08-22T00:00:00.000Z",
    );
  });

  test("is idempotent", () => {
    const once: Date = LlmCostBudgetEvaluator.getUtcDayStart(NOW);
    expect(LlmCostBudgetEvaluator.getUtcDayStart(once).getTime()).toBe(
      once.getTime(),
    );
  });
});

describe("LlmCostBudgetEvaluator.buildUsageQuery", () => {
  const dayStart: Date = LlmCostBudgetEvaluator.getUtcDayStart(NOW);

  test("the project's UTC day so far, totals only", () => {
    const budget: LlmCostBudget = makeBudget();

    const query: LlmUsageReadQuery = LlmCostBudgetEvaluator.buildUsageQuery({
      budget,
      dayStart,
      now: NOW,
    });

    expect(query.projectId).toBe(budget.projectId);
    expect(query.startTime).toBe(dayStart);
    expect(query.endTime).toBe(NOW);
    expect(query.dimension).toBe(LlmUsageDimension.None);
  });

  test("leaves an unscoped budget unscoped — it must see every call and point", () => {
    const query: LlmUsageReadQuery = LlmCostBudgetEvaluator.buildUsageQuery({
      budget: makeBudget(),
      dayStart,
      now: NOW,
    });

    expect(query.serviceId).toBeUndefined();
    expect(query.llmSystem).toBeUndefined();
    expect(query.llmModel).toBeUndefined();
    // A budget is not a person: no read scope, and the metrics are read.
    expect(query.serviceIds).toBeUndefined();
    expect(query.excludedServiceIds).toBeUndefined();
    expect(query.metricFilter).toBeUndefined();
  });

  test("carries the budget's service / provider / model scoping", () => {
    const serviceId: ObjectID = ObjectID.generate();

    const query: LlmUsageReadQuery = LlmCostBudgetEvaluator.buildUsageQuery({
      budget: makeBudget({
        serviceId: serviceId,
        llmSystem: "anthropic",
        llmModel: "claude-sonnet-4",
      }),
      dayStart,
      now: NOW,
    });

    expect(query.serviceId).toBe(serviceId);
    expect(query.llmSystem).toBe("anthropic");
    expect(query.llmModel).toBe("claude-sonnet-4");
  });
});

describe("LlmCostBudgetEvaluator.buildBudgetMetricRows", () => {
  test("builds one spend row and one percent row", () => {
    const budget: LlmCostBudget = makeBudget();

    const rows: Array<JSONObject> =
      LlmCostBudgetEvaluator.buildBudgetMetricRows({
        budget: budget,
        spendInUSD: 42.5,
        percentUsed: 42.5,
        now: NOW,
      });

    expect(rows).toHaveLength(2);

    const spendRow: JSONObject = rows[0]!;
    const percentRow: JSONObject = rows[1]!;

    expect(spendRow["name"]).toBe(LLM_BUDGET_SPEND_METRIC_NAME);
    expect(spendRow["value"]).toBe(42.5);
    expect(percentRow["name"]).toBe(LLM_BUDGET_PERCENT_METRIC_NAME);
    expect(percentRow["value"]).toBe(42.5);
  });

  test("rows carry the derived-metric row shape monitors expect", () => {
    const budget: LlmCostBudget = makeBudget();

    const rows: Array<JSONObject> =
      LlmCostBudgetEvaluator.buildBudgetMetricRows({
        budget: budget,
        spendInUSD: 1,
        percentUsed: 1,
        now: NOW,
      });

    for (const row of rows) {
      expect(row["projectId"]).toBe(budget.projectId!.toString());
      expect(row["metricPointType"]).toBe(MetricPointType.Gauge);
      expect(row["primaryEntityType"]).toBe(ServiceType.OpenTelemetry);
      expect(row["timeUnixNano"]).toBe((NOW.getTime() * 1_000_000).toString());
      expect(row["_id"]).toBeTruthy();
      expect(row["retentionDate"]).toBeTruthy();

      const attributes: Record<string, string> = row["attributes"] as Record<
        string,
        string
      >;
      expect(attributes[LLM_BUDGET_ID_ATTRIBUTE]).toBe(budget.id!.toString());
      expect(attributes[LLM_BUDGET_NAME_ATTRIBUTE]).toBe(budget.name);

      const attributeKeys: Array<string> = row[
        "attributeKeys"
      ] as Array<string>;
      expect(attributeKeys).toEqual(Object.keys(attributes).sort());
    }
  });

  test("scope attributes appear only when the budget is scoped", () => {
    const unscoped: Array<JSONObject> =
      LlmCostBudgetEvaluator.buildBudgetMetricRows({
        budget: makeBudget(),
        spendInUSD: 1,
        percentUsed: 1,
        now: NOW,
      });

    const unscopedAttributes: Record<string, string> = unscoped[0]![
      "attributes"
    ] as Record<string, string>;
    expect(unscopedAttributes[LLM_BUDGET_SERVICE_ID_ATTRIBUTE]).toBeUndefined();
    expect(unscopedAttributes[LLM_BUDGET_PROVIDER_ATTRIBUTE]).toBeUndefined();
    expect(unscopedAttributes[LLM_BUDGET_MODEL_ATTRIBUTE]).toBeUndefined();

    const serviceId: ObjectID = ObjectID.generate();
    const scoped: Array<JSONObject> =
      LlmCostBudgetEvaluator.buildBudgetMetricRows({
        budget: makeBudget({
          serviceId: serviceId,
          llmSystem: "openai",
          llmModel: "gpt-4o",
        }),
        spendInUSD: 1,
        percentUsed: 1,
        now: NOW,
      });

    const scopedAttributes: Record<string, string> = scoped[0]![
      "attributes"
    ] as Record<string, string>;
    expect(scopedAttributes[LLM_BUDGET_SERVICE_ID_ATTRIBUTE]).toBe(
      serviceId.toString(),
    );
    expect(scopedAttributes[LLM_BUDGET_PROVIDER_ATTRIBUTE]).toBe("openai");
    expect(scopedAttributes[LLM_BUDGET_MODEL_ATTRIBUTE]).toBe("gpt-4o");
  });

  test("omits service label for a Provider accounts budget even if a pre-migration row still holds serviceId (#6557)", () => {
    const serviceId: ObjectID = ObjectID.generate();
    const rows: Array<JSONObject> =
      LlmCostBudgetEvaluator.buildBudgetMetricRows({
        budget: makeBudget({
          spendSource: LlmBudgetSpendSource.Providers,
          serviceId: serviceId,
          llmSystem: "openai",
          llmModel: "gpt-4o",
        }),
        spendInUSD: 12,
        percentUsed: 12,
        now: NOW,
      });

    for (const row of rows) {
      const attributes: Record<string, string> = row["attributes"] as Record<
        string,
        string
      >;
      expect(attributes[LLM_BUDGET_SERVICE_ID_ATTRIBUTE]).toBeUndefined();
      expect(attributes[LLM_BUDGET_PROVIDER_ATTRIBUTE]).toBe("openai");
      expect(attributes[LLM_BUDGET_MODEL_ATTRIBUTE]).toBe("gpt-4o");
      expect(row["attributeKeys"]).not.toContain(
        LLM_BUDGET_SERVICE_ID_ATTRIBUTE,
      );
    }
  });

  test("the two rows share one point in time", () => {
    const rows: Array<JSONObject> =
      LlmCostBudgetEvaluator.buildBudgetMetricRows({
        budget: makeBudget(),
        spendInUSD: 5,
        percentUsed: 5,
        now: NOW,
      });

    expect(rows[0]!["time"]).toBe(rows[1]!["time"]);
    expect(rows[0]!["timeUnixNano"]).toBe(rows[1]!["timeUnixNano"]);
  });
});

function resetReads(): void {
  jest.clearAllMocks();
  mockSpanTotals([]);
  mockMetricTotals([]);
  mockedMetricService.insertJsonRows.mockResolvedValue(undefined as never);
  mockedBudgetService.updateOneById.mockResolvedValue(undefined as never);
  mockedTelemetryUtil.indexMetricNameServiceNameMap.mockResolvedValue(
    undefined as never,
  );
}

describe("LlmCostBudgetEvaluator.evaluateBudget — orchestration", () => {
  beforeEach(() => {
    resetReads();
  });

  function mockSpend(valueInUSD: number): void {
    mockSpanTotals([{ service: APP, costUsd: valueInUSD }]);
  }

  test("stamps spend on the budget row", async () => {
    const budget: LlmCostBudget = makeBudget();
    mockSpend(10);

    await LlmCostBudgetEvaluator.evaluateBudget({ budget, now: NOW });

    expect(mockedBudgetService.updateOneById).toHaveBeenCalledTimes(1);
    const updateArg: { id: ObjectID; data: Record<string, unknown> } =
      mockedBudgetService.updateOneById.mock.calls[0]![0] as {
        id: ObjectID;
        data: Record<string, unknown>;
      };
    // ObjectID getters return fresh instances — compare by value.
    expect(updateArg.id.toString()).toBe(budget.id!.toString());
    expect(updateArg.data["currentDaySpendInUSD"]).toBe(10);
    expect(updateArg.data["spendLastEvaluatedAt"]).toBe(NOW);
  });

  test("publishes spend and percent metric points", async () => {
    const budget: LlmCostBudget = makeBudget({ dailyBudgetInUSD: 200 });
    mockSpend(164);

    await LlmCostBudgetEvaluator.evaluateBudget({ budget, now: NOW });

    expect(mockedMetricService.insertJsonRows).toHaveBeenCalledTimes(1);
    const rows: Array<JSONObject> = mockedMetricService.insertJsonRows.mock
      .calls[0]![0] as Array<JSONObject>;

    expect(rows).toHaveLength(2);
    expect(rows[0]!["name"]).toBe(LLM_BUDGET_SPEND_METRIC_NAME);
    expect(rows[0]!["value"]).toBe(164);
    expect(rows[1]!["name"]).toBe(LLM_BUDGET_PERCENT_METRIC_NAME);
    expect(rows[1]!["value"]).toBe(82);
  });

  test("registers the metric names for the picker", async () => {
    const budget: LlmCostBudget = makeBudget();
    mockSpend(1);

    await LlmCostBudgetEvaluator.evaluateBudget({ budget, now: NOW });

    expect(
      mockedTelemetryUtil.indexMetricNameServiceNameMap,
    ).toHaveBeenCalledTimes(1);
    const registration: { metricNameServiceNameMap: Record<string, unknown> } =
      mockedTelemetryUtil.indexMetricNameServiceNameMap.mock.calls[0]![0] as {
        metricNameServiceNameMap: Record<string, unknown>;
      };
    expect(Object.keys(registration.metricNameServiceNameMap).sort()).toEqual(
      [LLM_BUDGET_PERCENT_METRIC_NAME, LLM_BUDGET_SPEND_METRIC_NAME].sort(),
    );
  });

  test("every service's spend is added up", async () => {
    const budget: LlmCostBudget = makeBudget();
    mockSpanTotals([
      { service: APP, costUsd: 3.5 },
      { service: CLAUDE_CODE, costUsd: 4.5 },
    ]);

    await LlmCostBudgetEvaluator.evaluateBudget({ budget, now: NOW });

    const updateArg: { data: Record<string, unknown> } = mockedBudgetService
      .updateOneById.mock.calls[0]![0] as {
      data: Record<string, unknown>;
    };
    expect(updateArg.data["currentDaySpendInUSD"]).toBe(8);
  });

  test("budgets missing required fields are skipped without side effects", async () => {
    const budget: LlmCostBudget = makeBudget();
    delete budget.dailyBudgetInUSD;

    await LlmCostBudgetEvaluator.evaluateBudget({ budget, now: NOW });

    expect(mockedSpanService.executeQuery).not.toHaveBeenCalled();
    expect(mockedMetricService.executeQuery).not.toHaveBeenCalled();
    expect(mockedBudgetService.updateOneById).not.toHaveBeenCalled();
    expect(mockedMetricService.insertJsonRows).not.toHaveBeenCalled();
  });

  test("both reads cover the UTC day so far, and fail loud", async () => {
    const budget: LlmCostBudget = makeBudget();
    mockSpend(1);

    await LlmCostBudgetEvaluator.evaluateBudget({ budget, now: NOW });

    const dayStart: string = OneUptimeDate.toClickhouseDateTime64(
      LlmCostBudgetEvaluator.getUtcDayStart(NOW),
    );
    const now: string = OneUptimeDate.toClickhouseDateTime64(NOW);

    for (const statement of [spanStatement(), metricStatement()]) {
      expect(values(statement)).toContain(budget.projectId!.toString());
      expect(values(statement)).toContain(dayStart);
      expect(values(statement)).toContain(now);
      expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
      expect(statement.query).not.toContain("'break'");
    }

    expect(spanStatement().query).toContain("AND isLlmSpan = 1");
  });

  /*
   * An agent run's, or a wrapper span's, repeat of its calls' cost is left
   * out of the sum (LlmCountedCallsSql), as on the Usage tab.
   */
  test("each model call's cost counts once", async () => {
    mockSpend(1);

    await LlmCostBudgetEvaluator.evaluateBudget({
      budget: makeBudget(),
      now: NOW,
    });

    expect(spanStatement().query).toContain(
      "sum(if(costCovered, 0, llmCost)) AS costUsd",
    );
    expect(spanStatement().query).toContain(
      "if(llmCost > 0, (cityHash64(traceId, spanId, 'c') IN (",
    );
  });
});

describe("LlmCostBudgetEvaluator.evaluateAllBudgets — sweep resilience", () => {
  beforeEach(() => {
    resetReads();
  });

  test("one failing budget never aborts the sweep", async () => {
    const failing: LlmCostBudget = makeBudget({ name: "failing" });
    const healthy: LlmCostBudget = makeBudget({ name: "healthy" });

    mockEnabledBudgets([failing, healthy]);
    // The failing budget's read times out, whichever project goes first.
    mockedSpanService.executeQuery.mockImplementation((async (
      statement: Statement,
    ): Promise<unknown> => {
      if (values(statement).includes(failing.projectId!.toString())) {
        throw new Error("ClickHouse timeout");
      }

      return answer([
        {
          serviceKey: APP,
          groupKey: "",
          calls: 1,
          erroredCalls: 0,
          inputTokens: 0,
          outputTokens: 0,
          totalTokens: 0,
          costUsd: 5,
        },
      ]);
    }) as never);

    await LlmCostBudgetEvaluator.evaluateAllBudgets();

    // The healthy budget still got its spend stamped and metrics published.
    expect(mockedBudgetService.updateOneById).toHaveBeenCalledTimes(1);
    const updateArg: { id: ObjectID; data: Record<string, unknown> } =
      mockedBudgetService.updateOneById.mock.calls[0]![0] as {
        id: ObjectID;
        data: Record<string, unknown>;
      };
    expect(updateArg.id.toString()).toBe(healthy.id!.toString());
    expect(updateArg.data["currentDaySpendInUSD"]).toBe(5);
    expect(mockedMetricService.insertJsonRows).toHaveBeenCalledTimes(1);
  });

  test("no enabled budgets means no ClickHouse queries at all", async () => {
    mockEnabledBudgets([]);

    await LlmCostBudgetEvaluator.evaluateAllBudgets();

    expect(mockedSpanService.executeQuery).not.toHaveBeenCalled();
    expect(mockedMetricService.executeQuery).not.toHaveBeenCalled();
  });

  test("only enabled budgets are loaded, with when each was last evaluated", async () => {
    mockEnabledBudgets([]);

    await LlmCostBudgetEvaluator.evaluateAllBudgets();

    const findArg: {
      query: Record<string, unknown>;
      select: Record<string, unknown>;
      props: Record<string, unknown>;
    } = mockedBudgetService.forEachBatchByKeyset.mock.calls[0]![0] as {
      query: Record<string, unknown>;
      select: Record<string, unknown>;
      props: Record<string, unknown>;
    };
    expect(findArg.query).toEqual({ isEnabled: true });
    expect(findArg.props).toEqual({ isRoot: true });
    expect(findArg.select).toEqual({
      _id: true,
      projectId: true,
      name: true,
      dailyBudgetInUSD: true,
      serviceId: true,
      llmSystem: true,
      llmModel: true,
      spendSource: true,
      spendLastEvaluatedAt: true,
    });
  });

  test("budgets an evaluation skips are not read for", async () => {
    const noAmount: LlmCostBudget = makeBudget({ name: "no amount" });
    delete noAmount.dailyBudgetInUSD;
    mockEnabledBudgets([noAmount]);

    await LlmCostBudgetEvaluator.evaluateAllBudgets();

    expect(mockedSpanService.executeQuery).not.toHaveBeenCalled();
    expect(mockedMetricService.executeQuery).not.toHaveBeenCalled();
    expect(mockedBudgetService.updateOneById).not.toHaveBeenCalled();
  });

  test("a project whose evaluation throws never stops the other projects", async () => {
    const first: LlmCostBudget = makeBudget({ name: "first" });
    const second: LlmCostBudget = makeBudget({ name: "second" });
    mockEnabledBudgets([first, second]);
    mockSpanTotals([{ service: APP, costUsd: 2 }]);

    const evaluateProject: jest.SpyInstance = jest.spyOn(
      LlmCostBudgetEvaluator,
      "evaluateProjectBudgets",
    );
    evaluateProject.mockRejectedValueOnce(new Error("unexpected") as never);
    let projectsEvaluated: number = 0;

    try {
      await LlmCostBudgetEvaluator.evaluateAllBudgets();
      projectsEvaluated = evaluateProject.mock.calls.length;
    } finally {
      evaluateProject.mockRestore();
    }

    expect(projectsEvaluated).toBe(2);
    expect(mockedBudgetService.updateOneById).toHaveBeenCalledTimes(1);
  });
});

/*
 * A sweep stops at the run's deadline (issue #8103): its time limit, or its
 * lease lost (RunCron, CronLock). The projects in flight finish; no further
 * one starts, and the next tick starts with the projects this one did not
 * reach (#12262). The job takes no lock of its own any more: RunCron runs
 * one sweep at a time.
 */
describe("LlmCostBudgetEvaluator.evaluateAllBudgets — the run's deadline", () => {
  const spendRow: Array<JSONObject> = [
    {
      serviceKey: APP,
      groupKey: "",
      calls: 1,
      erroredCalls: 0,
      inputTokens: 0,
      outputTokens: 0,
      totalTokens: 0,
      costUsd: 5,
    },
  ];

  beforeEach(() => {
    resetReads();
  });

  test("evaluates every budget while the deadline has not passed", async () => {
    const first: LlmCostBudget = makeBudget({ name: "first" });
    const second: LlmCostBudget = makeBudget({ name: "second" });

    mockEnabledBudgets([first, second]);
    mockedSpanService.executeQuery.mockResolvedValue(answer(spendRow) as never);

    await LlmCostBudgetEvaluator.evaluateAllBudgets({
      deadline: new JobDeadline(),
    });

    expect(mockedBudgetService.updateOneById).toHaveBeenCalledTimes(2);
  });

  test("the projects in flight finish; no further one starts once the deadline has passed", async () => {
    // Six projects of one budget each, never evaluated: they go by project id.
    const budgets: Array<LlmCostBudget> = [1, 2, 3, 4, 5, 6].map(
      (rank: number): LlmCostBudget => {
        return makeBudget({
          name: `budget ${rank}`,
          projectId: projectRanked(rank),
        });
      },
    );
    const deadline: JobDeadline = new JobDeadline();
    let release: () => void = (): void => {};
    const held: Promise<void> = new Promise<void>(
      (resolve: () => void): void => {
        release = resolve;
      },
    );

    mockEnabledBudgets(budgets);
    // Every read waits until the test lets it answer.
    mockedSpanService.executeQuery.mockImplementation(
      (async (): Promise<unknown> => {
        await held;
        return answer(spendRow);
      }) as never,
    );
    mockedMetricService.executeQuery.mockImplementation(
      (async (): Promise<unknown> => {
        await held;
        return answer([]);
      }) as never,
    );

    const sweep: Promise<void> = LlmCostBudgetEvaluator.evaluateAllBudgets({
      deadline: deadline,
    });

    // Four projects are read at once: their reads are in flight.
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 0);
    });
    expect(mockedSpanService.executeQuery).toHaveBeenCalledTimes(4);
    expect(mockedMetricService.executeQuery).toHaveBeenCalledTimes(4);

    // The time limit runs out while they are read.
    deadline.end();
    release();
    await sweep;

    // The four in flight finished: their spend stamped, their points published.
    expect(stampedBudgetIds()).toEqual(
      budgets.slice(0, 4).map((budget: LlmCostBudget): string => {
        return budget.id!.toString();
      }),
    );
    expect(mockedMetricService.insertJsonRows).toHaveBeenCalledTimes(4);
    // The other two were never read.
    expect(mockedSpanService.executeQuery).toHaveBeenCalledTimes(4);
    expect(mockedMetricService.executeQuery).toHaveBeenCalledTimes(4);
  });

  test("evaluates no budget when the deadline passed before the sweep", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    mockEnabledBudgets([makeBudget({ name: "first" })]);

    await LlmCostBudgetEvaluator.evaluateAllBudgets({ deadline: deadline });

    expect(mockedSpanService.executeQuery).not.toHaveBeenCalled();
    expect(mockedBudgetService.updateOneById).not.toHaveBeenCalled();
    expect(mockedMetricService.insertJsonRows).not.toHaveBeenCalled();
  });
});

describe("LlmCostBudgetEvaluator.groupByProjectStalestFirst", () => {
  function at(hour: number): Date {
    return new Date(Date.UTC(2026, 7, 22, hour, 0, 0));
  }

  function names(projects: Array<Array<LlmCostBudget>>): Array<Array<string>> {
    return projects.map((budgets: Array<LlmCostBudget>): Array<string> => {
      return budgets.map((budget: LlmCostBudget): string => {
        return budget.name || "";
      });
    });
  }

  test("a project never evaluated goes first, then the one evaluated longest ago", () => {
    const projects: Array<Array<LlmCostBudget>> =
      LlmCostBudgetEvaluator.groupByProjectStalestFirst([
        makeBudget({
          name: "recent",
          projectId: projectRanked(1),
          spendLastEvaluatedAt: at(12),
        }),
        makeBudget({
          name: "older",
          projectId: projectRanked(2),
          spendLastEvaluatedAt: at(9),
        }),
        makeBudget({ name: "never", projectId: projectRanked(3) }),
      ]);

    expect(names(projects)).toEqual([["never"], ["older"], ["recent"]]);
  });

  test("a project waits as long as its budget that has waited longest", () => {
    const projects: Array<Array<LlmCostBudget>> =
      LlmCostBudgetEvaluator.groupByProjectStalestFirst([
        makeBudget({
          name: "a, just now",
          projectId: projectRanked(1),
          spendLastEvaluatedAt: at(12),
        }),
        makeBudget({
          name: "b",
          projectId: projectRanked(2),
          spendLastEvaluatedAt: at(10),
        }),
        makeBudget({
          name: "a, long ago",
          projectId: projectRanked(1),
          spendLastEvaluatedAt: at(8),
        }),
        makeBudget({
          name: "c",
          projectId: projectRanked(3),
          spendLastEvaluatedAt: at(11),
        }),
        // A budget added since: never evaluated, so its project goes first.
        makeBudget({ name: "c, new", projectId: projectRanked(3) }),
      ]);

    expect(names(projects)).toEqual([
      ["c", "c, new"],
      ["a, just now", "a, long ago"],
      ["b"],
    ]);
  });

  test("ties go by the project's id; a project's budgets keep the order they were read in", () => {
    const projects: Array<Array<LlmCostBudget>> =
      LlmCostBudgetEvaluator.groupByProjectStalestFirst([
        makeBudget({ name: "third", projectId: projectRanked(3) }),
        makeBudget({ name: "first, read first", projectId: projectRanked(1) }),
        makeBudget({ name: "second", projectId: projectRanked(2) }),
        makeBudget({ name: "first, read last", projectId: projectRanked(1) }),
      ]);

    expect(names(projects)).toEqual([
      ["first, read first", "first, read last"],
      ["second"],
      ["third"],
    ]);
  });

  test("an evaluation time that is not a time counts as never evaluated", () => {
    const unreadable: LlmCostBudget = makeBudget({
      name: "unreadable",
      projectId: projectRanked(2),
    });
    unreadable.spendLastEvaluatedAt = new Date("not a time");

    const projects: Array<Array<LlmCostBudget>> =
      LlmCostBudgetEvaluator.groupByProjectStalestFirst([
        makeBudget({
          name: "evaluated",
          projectId: projectRanked(1),
          spendLastEvaluatedAt: at(1),
        }),
        unreadable,
      ]);

    expect(names(projects)).toEqual([["unreadable"], ["evaluated"]]);
  });
});

describe("LlmCostBudgetEvaluator.loadEnabledBudgets", () => {
  beforeEach(() => {
    resetReads();
  });

  // One read of at most 10,000 once left every budget past it never evaluated.
  test("reads every enabled budget, a page at a time, past the 10,000 one read held", async () => {
    const budgets: Array<LlmCostBudget> = Array.from(
      { length: 12001 },
      (_value: unknown, index: number): LlmCostBudget => {
        return makeBudget({ name: `budget ${index}` });
      },
    );
    mockEnabledBudgets(budgets, 1000);

    const loaded: Array<LlmCostBudget> =
      await LlmCostBudgetEvaluator.loadEnabledBudgets();

    expect(loaded).toHaveLength(12001);
    expect(loaded[0]).toBe(budgets[0]);
    expect(loaded[12000]).toBe(budgets[12000]);
    expect(
      (
        mockedBudgetService.forEachBatchByKeyset.mock.calls[0]![0] as {
          batchSize: number;
        }
      ).batchSize,
    ).toBe(1000);
  });
});

// A service that sends calls without a price, and its own cost metric.
const SEARCH: string = "a1000000000000000000000000000004";
// An app that calls Azure OpenAI, some of its calls stored under the older spelling.
const CHAT: string = "a1000000000000000000000000000005";

// One row of a project's AI calls by service, provider and model.
interface ScopeCalls {
  service: string;
  system?: string | undefined;
  model?: string | undefined;
  calls?: number | undefined;
  inputTokens?: number | undefined;
  costUsd?: number | undefined;
}

// One row of a project's usage metrics by metric, service, provider, model and token type.
interface ScopeMetric {
  service: string;
  metric?: string | undefined;
  system?: string | undefined;
  providerName?: string | undefined;
  model?: string | undefined;
  tokenType?: string | undefined;
  value: number;
}

// The row ClickHouse answers for it (LlmUsageReader.buildBudgetScopesSpanStatement).
function scopeCallsRow(row: ScopeCalls): JSONObject {
  return {
    serviceKey: row.service,
    llmSystemKey: row.system ?? "",
    llmModelKey: row.model ?? "",
    calls: row.calls ?? 1,
    erroredCalls: 0,
    inputTokens: row.inputTokens ?? 0,
    outputTokens: 0,
    totalTokens: row.inputTokens ?? 0,
    costUsd: row.costUsd ?? 0,
  };
}

// The row ClickHouse answers for it (LlmMetricUsageReader.buildBudgetScopesStatement).
function scopeMetricRow(row: ScopeMetric): JSONObject {
  return {
    metric: row.metric || "claude_code.cost.usage",
    serviceKey: row.service,
    systemKey: row.system ?? "",
    providerNameKey: row.providerName ?? "",
    modelKey: row.model ?? "",
    tokenType: row.tokenType ?? "",
    value: row.value,
  };
}

// Whether a statement is a project's read by service, provider and model.
function isProjectRead(statement: Statement): boolean {
  return (
    statement.query.includes("llmSystemKey") ||
    statement.query.includes("providerNameKey")
  );
}

// What ClickHouse answers a project's two reads by service, provider and model.
function mockProjectReads(data: {
  calls: Array<ScopeCalls>;
  metrics: Array<ScopeMetric>;
}): void {
  mockedSpanService.executeQuery.mockResolvedValue(
    answer(data.calls.map(scopeCallsRow)) as never,
  );
  mockedMetricService.executeQuery.mockResolvedValue(
    answer(data.metrics.map(scopeMetricRow)) as never,
  );
}

// The spend stamped on each budget, by its id.
function stampedSpend(): Map<string, number> {
  const spend: Map<string, number> = new Map();

  for (const call of mockedBudgetService.updateOneById.mock.calls) {
    const update: { id: ObjectID; data: Record<string, unknown> } = call[0] as {
      id: ObjectID;
      data: Record<string, unknown>;
    };
    spend.set(
      update.id.toString(),
      update.data["currentDaySpendInUSD"] as number,
    );
  }

  return spend;
}

describe("LlmCostBudgetEvaluator.evaluateProjectBudgets — one read of the project's day (#12262)", () => {
  const PROJECT: ObjectID = projectRanked(1);

  /*
   * One project's day: an app's calls through OpenAI (some stored under
   * the older spelling) and its own cost metric too, an app on Azure
   * OpenAI under both spellings, a service whose calls carry no price and
   * whose cost metric does, Claude Code's and Codex's metrics.
   */
  const CALLS: Array<ScopeCalls> = [
    { service: APP, system: "openai", model: "gpt-4o", costUsd: 3 },
    { service: APP, system: "OpenAI", model: "gpt-4o", costUsd: 1 },
    { service: APP, system: "openai", model: "gpt-4o-mini", costUsd: 0.5 },
    { service: CHAT, system: "azure.ai.openai", model: "gpt-4o", costUsd: 2 },
    { service: CHAT, system: "az.ai.openai", model: "gpt-4o", costUsd: 0.25 },
    {
      service: SEARCH,
      system: "anthropic",
      model: "claude-haiku",
      inputTokens: 1000,
    },
  ];

  const METRICS: Array<ScopeMetric> = [
    // The app's own cost metric: its calls report a cost, so they count instead.
    {
      service: APP,
      metric: "gen_ai.client.cost",
      system: "openai",
      model: "gpt-4o",
      value: 4,
    },
    { service: CLAUDE_CODE, model: "claude-sonnet-4", value: 6 },
    { service: CODEX, metric: "codex.turn.cost_microusd", value: 2500000 },
    {
      service: SEARCH,
      metric: "gen_ai.client.cost",
      providerName: "anthropic",
      model: "claude-haiku",
      value: 0.75,
    },
  ];

  // Each budget, and the spend its own read makes of the day above.
  const CASES: Array<{
    name: string;
    scope: Partial<LlmCostBudget>;
    spend: number;
  }> = [
    // Calls 4.5 + 2.25, metrics 6 + 2.5 + 0.75.
    { name: "unscoped", scope: {}, spend: 16 },
    {
      name: "the OpenAI app",
      scope: { serviceId: new ObjectID(APP) },
      spend: 4.5,
    },
    // Both spellings of OpenAI; the app's cost metric does not count twice.
    { name: "OpenAI", scope: { llmSystem: "openai" }, spend: 4.5 },
    // Both spellings of Azure OpenAI.
    {
      name: "Azure OpenAI",
      scope: { llmSystem: "azure.ai.openai" },
      spend: 2.25,
    },
    { name: "gpt-4o", scope: { llmModel: "gpt-4o" }, spend: 6.25 },
    {
      name: "Claude Code's model",
      scope: { llmModel: "claude-sonnet-4" },
      spend: 6,
    },
    // gen_ai.provider.name names the provider of the search's cost metric.
    { name: "Anthropic", scope: { llmSystem: "anthropic" }, spend: 0.75 },
    {
      name: "the search, on Anthropic, on its model",
      scope: {
        serviceId: new ObjectID(SEARCH),
        llmSystem: "anthropic",
        llmModel: "claude-haiku",
      },
      spend: 0.75,
    },
    { name: "a model nobody called", scope: { llmModel: "gpt-5" }, spend: 0 },
  ];

  beforeEach(() => {
    resetReads();
  });

  function budgetsOf(projectId: ObjectID): Array<LlmCostBudget> {
    return CASES.map(
      (item: {
        name: string;
        scope: Partial<LlmCostBudget>;
      }): LlmCostBudget => {
        return makeBudget({
          name: item.name,
          projectId: projectId,
          ...item.scope,
        });
      },
    );
  }

  test("a project's budgets on the telemetry cost two reads, whatever their number, each with its own scope's spend", async () => {
    const budgets: Array<LlmCostBudget> = budgetsOf(PROJECT);
    mockProjectReads({ calls: CALLS, metrics: METRICS });

    await LlmCostBudgetEvaluator.evaluateProjectBudgets({
      budgets: budgets,
      now: NOW,
    });

    // One read of the calls and one of the metrics, by service, provider and model.
    expect(mockedSpanService.executeQuery).toHaveBeenCalledTimes(1);
    expect(mockedMetricService.executeQuery).toHaveBeenCalledTimes(1);
    expect(spanStatement().query).toContain(
      "GROUP BY serviceKey, llmSystemKey, llmModelKey",
    );
    expect(metricStatement().query).toContain(
      "GROUP BY metric, serviceKey, systemKey, providerNameKey, modelKey, tokenType",
    );

    // The project's UTC day so far, and nothing narrower.
    const dayStart: string = OneUptimeDate.toClickhouseDateTime64(
      LlmCostBudgetEvaluator.getUtcDayStart(NOW),
    );
    for (const statement of [spanStatement(), metricStatement()]) {
      expect(values(statement)).toContain(PROJECT.toString());
      expect(values(statement)).toContain(dayStart);
      expect(values(statement)).toContain(
        OneUptimeDate.toClickhouseDateTime64(NOW),
      );
      expect(statement.query).not.toContain("AND primaryEntityId = ");
      expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
    }

    const spend: Map<string, number> = stampedSpend();
    expect(spend.size).toBe(CASES.length);
    budgets.forEach((budget: LlmCostBudget, index: number) => {
      expect({
        name: budget.name,
        spend: spend.get(budget.id!.toString()),
      }).toEqual({ name: budget.name, spend: CASES[index]!.spend });
    });
    expect(mockedMetricService.insertJsonRows).toHaveBeenCalledTimes(
      CASES.length,
    );
  });

  test("three projects of three, one and two budgets: two reads each", async () => {
    const budgets: Array<LlmCostBudget> = [
      ...budgetsOf(projectRanked(1)).slice(0, 3),
      ...budgetsOf(projectRanked(2)).slice(0, 1),
      ...budgetsOf(projectRanked(3)).slice(0, 2),
    ];
    mockEnabledBudgets(budgets);
    mockedSpanService.executeQuery.mockImplementation((async (
      statement: Statement,
    ): Promise<unknown> => {
      return answer(
        isProjectRead(statement)
          ? CALLS.map(scopeCallsRow)
          : [
              {
                serviceKey: APP,
                groupKey: "",
                calls: 1,
                erroredCalls: 0,
                inputTokens: 0,
                outputTokens: 0,
                totalTokens: 0,
                costUsd: 6.75,
              },
            ],
      );
    }) as never);

    await LlmCostBudgetEvaluator.evaluateAllBudgets();

    // Each budget once read both signals: six reads of each.
    expect(mockedSpanService.executeQuery).toHaveBeenCalledTimes(3);
    expect(mockedMetricService.executeQuery).toHaveBeenCalledTimes(3);
    expect(mockedBudgetService.updateOneById).toHaveBeenCalledTimes(6);
  });

  test("a project with one budget on the telemetry reads it as before, narrowed to its scope", async () => {
    const budget: LlmCostBudget = makeBudget({
      projectId: PROJECT,
      serviceId: new ObjectID(APP),
    });
    mockSpanTotals([{ service: APP, costUsd: 4.5 }]);

    await LlmCostBudgetEvaluator.evaluateProjectBudgets({
      budgets: [budget],
      now: NOW,
    });

    expect(mockedSpanService.executeQuery).toHaveBeenCalledTimes(1);
    expect(isProjectRead(spanStatement())).toBe(false);
    expect(isProjectRead(metricStatement())).toBe(false);
    expect(spanStatement().query).toContain("AND primaryEntityId = ");
    expect(stampedSpend().get(budget.id!.toString())).toBe(4.5);
  });

  test("a budget on the provider accounts reads their bill beside the project's read", async () => {
    const budgets: Array<LlmCostBudget> = budgetsOf(PROJECT).slice(0, 2);
    const onBill: LlmCostBudget = makeBudget({
      name: "the bill",
      projectId: PROJECT,
      spendSource: LlmBudgetSpendSource.Providers,
      llmSystem: "openai",
    });
    mockProjectReads({ calls: CALLS, metrics: METRICS });
    const bill: jest.SpyInstance = jest
      .spyOn(LlmProviderSpend, "getCostInUSD")
      .mockResolvedValue(7.5 as never);

    let billsRead: number = 0;

    try {
      await LlmCostBudgetEvaluator.evaluateProjectBudgets({
        budgets: [budgets[0]!, onBill, budgets[1]!],
        now: NOW,
      });
      billsRead = bill.mock.calls.length;
    } finally {
      bill.mockRestore();
    }

    expect(mockedSpanService.executeQuery).toHaveBeenCalledTimes(1);
    expect(isProjectRead(spanStatement())).toBe(true);
    expect(billsRead).toBe(1);
    expect(stampedSpend()).toEqual(
      new Map([
        [budgets[0]!.id!.toString(), 16],
        [onBill.id!.toString(), 7.5],
        [budgets[1]!.id!.toString(), 4.5],
      ]),
    );
  });

  test("a project's rows past what one read returns: each budget reads its own", async () => {
    const budgets: Array<LlmCostBudget> = budgetsOf(PROJECT).slice(0, 2);
    // More rows than one read returns: the read cannot be trusted whole.
    const tooMany: Array<JSONObject> = Array.from(
      { length: LLM_USAGE_MAX_ROWS + 1 },
      (_value: unknown, index: number): JSONObject => {
        return scopeCallsRow({
          service: APP,
          model: `model ${index}`,
          costUsd: 1,
        });
      },
    );
    mockedSpanService.executeQuery.mockImplementation((async (
      statement: Statement,
    ): Promise<unknown> => {
      return answer(
        isProjectRead(statement)
          ? tooMany
          : [
              {
                serviceKey: APP,
                groupKey: "",
                calls: 1,
                erroredCalls: 0,
                inputTokens: 0,
                outputTokens: 0,
                totalTokens: 0,
                costUsd: 5,
              },
            ],
      );
    }) as never);

    await LlmCostBudgetEvaluator.evaluateProjectBudgets({
      budgets: budgets,
      now: NOW,
    });

    // The project's read, then each budget's own.
    expect(mockedSpanService.executeQuery).toHaveBeenCalledTimes(3);
    expect(mockedMetricService.executeQuery).toHaveBeenCalledTimes(3);
    expect(Array.from(stampedSpend().values())).toEqual([5, 5]);
  });

  test("a failed project read fails its budgets on the telemetry, never its bill's budget or another project", async () => {
    const failing: Array<LlmCostBudget> = budgetsOf(projectRanked(1)).slice(
      0,
      2,
    );
    const onBill: LlmCostBudget = makeBudget({
      name: "the bill",
      projectId: projectRanked(1),
      spendSource: LlmBudgetSpendSource.Providers,
    });
    const healthy: Array<LlmCostBudget> = budgetsOf(projectRanked(2)).slice(
      0,
      2,
    );
    mockEnabledBudgets([...failing, onBill, ...healthy]);
    mockProjectReads({ calls: CALLS, metrics: METRICS });
    mockedSpanService.executeQuery.mockImplementation((async (
      statement: Statement,
    ): Promise<unknown> => {
      if (values(statement).includes(projectRanked(1).toString())) {
        throw new Error("ClickHouse timeout");
      }

      return answer(CALLS.map(scopeCallsRow));
    }) as never);
    const bill: jest.SpyInstance = jest
      .spyOn(LlmProviderSpend, "getCostInUSD")
      .mockResolvedValue(7.5 as never);

    try {
      await LlmCostBudgetEvaluator.evaluateAllBudgets();
    } finally {
      bill.mockRestore();
    }

    // A failed read is not "nothing spent": those budgets keep their last figure.
    expect(stampedSpend()).toEqual(
      new Map([
        [onBill.id!.toString(), 7.5],
        [healthy[0]!.id!.toString(), 16],
        [healthy[1]!.id!.toString(), 4.5],
      ]),
    );
  });
});

/*
 * A budget's spend from its project's rows is the figure its own read
 * makes: the rows of its scope, folded the same way. Each seeded project
 * is read both ways - its own read answered with what ClickHouse answers
 * a read narrowed to the budget's scope (the calls of its service,
 * provider under any spelling and model, added up by service; the metric
 * points likewise, either provider key, by metric, service and token type).
 */
describe("LlmCostBudgetEvaluator.resolveSpendFromRows — the figure a budget's own read makes (#12262)", () => {
  const DAY_START: Date = new Date(Date.UTC(2026, 7, 22, 0, 0, 0));
  const SERVICES: Array<string> = [APP, CLAUDE_CODE, CODEX, SEARCH, CHAT];
  const CALL_PROVIDERS: Array<string> = [
    "openai",
    "OpenAI",
    "azure.ai.openai",
    "az.ai.openai",
    "anthropic",
    "",
  ];
  const METRIC_PROVIDERS: Array<string> = [
    "openai",
    "azure.ai.openai",
    "az.ai.openai",
    "anthropic",
    "",
  ];
  const MODELS: Array<string> = [
    "gpt-4o",
    "gpt-4o-mini",
    "claude-sonnet-4",
    "",
  ];
  const METRICS: Array<{ name: string; tokenTypes: Array<string> }> = [
    { name: "claude_code.cost.usage", tokenTypes: [""] },
    { name: "gen_ai.client.cost", tokenTypes: [""] },
    { name: "codex.turn.cost_microusd", tokenTypes: [""] },
    { name: "gen_ai.client.token.usage", tokenTypes: ["input", "output"] },
    {
      name: "claude_code.token.usage",
      tokenTypes: ["input", "output", "cacheRead"],
    },
  ];
  const BUDGET_PROVIDERS: Array<string | undefined> = [
    undefined,
    "openai",
    "azure.ai.openai",
    "anthropic",
  ];
  const BUDGET_MODELS: Array<string | undefined> = [
    undefined,
    "gpt-4o",
    "claude-sonnet-4",
    "",
  ];

  beforeEach(() => {
    resetReads();
  });

  function pick<T>(random: SeededRandom, items: Array<T>): T {
    return items[random(items.length)] as T;
  }

  // A cost in cents, now and then none at all.
  function cost(random: SeededRandom): number {
    return random(10) < 3 ? 0 : random(50001) / 100;
  }

  // Rows that share their keys are one row, as ClickHouse groups them.
  function merge<T extends { value: number }>(
    rows: Array<{ key: string; row: T }>,
  ): Array<T> {
    const merged: Map<string, T> = new Map();

    for (const item of rows) {
      const kept: T | undefined = merged.get(item.key);
      merged.set(
        item.key,
        kept ? { ...kept, value: kept.value + item.row.value } : item.row,
      );
    }

    return Array.from(merged.values());
  }

  test("400 seeded projects, five budgets each: the same spend and source both ways", async () => {
    const random: SeededRandom = seededRandom(12262);
    const sources: Map<string, number> = new Map();
    let compared: number = 0;

    for (let project: number = 0; project < 400; project++) {
      const calls: Array<ScopeCalls & { value: number }> = merge(
        Array.from(
          { length: random(9) },
          (): {
            key: string;
            row: ScopeCalls & { value: number };
          } => {
            const row: ScopeCalls & { value: number } = {
              service: pick(random, SERVICES),
              system: pick(random, CALL_PROVIDERS),
              model: pick(random, MODELS),
              calls: 1 + random(20),
              inputTokens: random(5000),
              value: cost(random),
            };

            return {
              key: `${row.service}|${row.system}|${row.model}`,
              row: row,
            };
          },
        ),
      ).map(
        (
          row: ScopeCalls & { value: number },
        ): ScopeCalls & {
          value: number;
        } => {
          return { ...row, costUsd: row.value };
        },
      );

      const metrics: Array<ScopeMetric> = merge(
        Array.from(
          { length: random(9) },
          (): {
            key: string;
            row: ScopeMetric;
          } => {
            const metric: { name: string; tokenTypes: Array<string> } = pick(
              random,
              METRICS,
            );
            const row: ScopeMetric = {
              service: pick(random, SERVICES),
              metric: metric.name,
              system: pick(random, METRIC_PROVIDERS),
              providerName: pick(random, METRIC_PROVIDERS),
              model: pick(random, MODELS),
              tokenType: pick(random, metric.tokenTypes),
              value:
                metric.name === "codex.turn.cost_microusd"
                  ? random(5000000)
                  : metric.name.includes("token")
                    ? random(100000)
                    : cost(random),
            };

            return {
              key: [
                row.metric,
                row.service,
                row.system,
                row.providerName,
                row.model,
                row.tokenType,
              ].join("|"),
              row: row,
            };
          },
        ),
      );

      const rows: LlmProjectSpendRows = {
        calls: LlmUsageReader.toBudgetScopeSpanRows(calls.map(scopeCallsRow)),
        metrics: LlmMetricUsageReader.toBudgetScopeRows(
          metrics.map(scopeMetricRow),
        ),
      };

      for (let index: number = 0; index < 5; index++) {
        // Drawn in this order: a service now and then, a provider, a model.
        const scope: Partial<LlmCostBudget> = {};

        if (random(3) === 0) {
          scope.serviceId = new ObjectID(pick(random, SERVICES));
        }

        const drawnSystem: string | undefined = pick(random, BUDGET_PROVIDERS);
        const drawnModel: string | undefined = pick(random, BUDGET_MODELS);

        if (drawnSystem !== undefined) {
          scope.llmSystem = drawnSystem;
        }

        if (drawnModel !== undefined) {
          scope.llmModel = drawnModel;
        }

        const budget: LlmCostBudget = makeBudget(scope);
        const serviceId: string | undefined = budget.serviceId?.toString();
        const spellings: Array<string> | undefined = budget.llmSystem
          ? getLlmProviderStoredValues(budget.llmSystem)
          : undefined;
        const model: string | undefined = budget.llmModel || undefined;

        // The calls a read narrowed to the budget's scope adds up, by service.
        const ownCalls: Map<string, JSONObject> = new Map();
        for (const row of calls) {
          if (
            (serviceId !== undefined && row.service !== serviceId) ||
            (spellings !== undefined &&
              !spellings.includes(row.system || "")) ||
            (model !== undefined && row.model !== model)
          ) {
            continue;
          }

          const total: JSONObject = ownCalls.get(row.service) || {
            serviceKey: row.service,
            groupKey: "",
            calls: 0,
            erroredCalls: 0,
            inputTokens: 0,
            outputTokens: 0,
            totalTokens: 0,
            costUsd: 0,
          };
          total["calls"] = (total["calls"] as number) + (row.calls ?? 0);
          total["inputTokens"] =
            (total["inputTokens"] as number) + (row.inputTokens ?? 0);
          total["totalTokens"] =
            (total["totalTokens"] as number) + (row.inputTokens ?? 0);
          total["costUsd"] = (total["costUsd"] as number) + (row.costUsd ?? 0);
          ownCalls.set(row.service, total);
        }

        // The metric points it adds up, by metric, service and token type.
        const ownMetrics: Map<string, JSONObject> = new Map();
        for (const row of metrics) {
          if (
            (serviceId !== undefined && row.service !== serviceId) ||
            (spellings !== undefined &&
              !spellings.includes(row.system || "") &&
              !spellings.includes(row.providerName || "")) ||
            (model !== undefined && row.model !== model)
          ) {
            continue;
          }

          const key: string = `${row.metric}|${row.service}|${row.tokenType}`;
          const total: JSONObject = ownMetrics.get(key) || {
            metric: row.metric || "",
            serviceKey: row.service,
            groupKey: "",
            groupAttribute: "",
            tokenType: row.tokenType || "",
            value: 0,
          };
          total["value"] = (total["value"] as number) + row.value;
          ownMetrics.set(key, total);
        }

        mockedSpanService.executeQuery.mockResolvedValue(
          answer(Array.from(ownCalls.values())) as never,
        );
        mockedMetricService.executeQuery.mockResolvedValue(
          answer(Array.from(ownMetrics.values())) as never,
        );

        const own: LlmResolvedSpend = await LlmCostBudgetEvaluator.resolveSpend(
          { budget: budget, dayStart: DAY_START, now: NOW },
        );
        const fromRows: LlmResolvedSpend =
          LlmCostBudgetEvaluator.resolveSpendFromRows({
            budget: budget,
            rows: rows,
          });

        expect(fromRows.source).toBe(own.source);
        expect(fromRows.spendInUSD).toBeCloseTo(own.spendInUSD, 6);
        sources.set(own.source, (sources.get(own.source) || 0) + 1);
        compared++;
      }
    }

    expect(compared).toBe(2000);
    // Every way a budget's figure comes about was met many times.
    for (const source of ["spans", "metrics", "both", "none"]) {
      expect(sources.get(source) || 0).toBeGreaterThan(50);
    }
  });
});

/*
 * With more budgets than a sweep reaches before its deadline, each sweep
 * starts with the projects waiting longest: successive sweeps reach every
 * budget, where a fixed order cut the same last budgets every time and they
 * never fed their monitors (#12262).
 */
describe("LlmCostBudgetEvaluator.evaluateAllBudgets — every budget in turn (#12262)", () => {
  beforeEach(() => {
    resetReads();
  });

  test("12,000 budgets and a short deadline: successive sweeps reach every budget, the longest waiting first", async () => {
    const random: SeededRandom = seededRandom(120000);
    // 4,000 projects: 1,000 of one budget, 2,000 of four, 1,000 of three.
    const budgets: Array<LlmCostBudget> = [];
    for (let project: number = 0; project < 4000; project++) {
      const count: number = project < 1000 ? 1 : project < 3000 ? 4 : 3;
      for (let index: number = 0; index < count; index++) {
        budgets.push(makeBudget({ projectId: projectRanked(project) }));
      }
    }
    expect(budgets).toHaveLength(12000);

    const byId: Map<string, LlmCostBudget> = new Map(
      budgets.map((budget: LlmCostBudget): [string, LlmCostBudget] => {
        return [budget.id!.toString(), budget];
      }),
    );
    // The table in no particular order.
    mockEnabledBudgets(shuffled(budgets, random));

    // The table stamps each evaluation with its sweep's time.
    let clock: number = Date.UTC(2026, 7, 22, 0, 0, 0);
    mockedBudgetService.updateOneById.mockImplementation((async (options: {
      id: ObjectID;
    }): Promise<void> => {
      byId.get(options.id.toString())!.spendLastEvaluatedAt = new Date(clock);
    }) as never);
    mockedMetricService.executeQuery.mockResolvedValue(answer([]) as never);

    // Each sweep's deadline passes once 700 projects' reads have started.
    const PROJECTS_BEFORE_DEADLINE: number = 700;
    let sweeps: number = 0;

    const waitingSince: () => Map<string, number> = (): Map<string, number> => {
      const since: Map<string, number> = new Map();
      for (const budget of budgets) {
        const project: string = budget.projectId!.toString();
        const at: number = budget.spendLastEvaluatedAt
          ? budget.spendLastEvaluatedAt.getTime()
          : Number.NEGATIVE_INFINITY;
        since.set(project, Math.min(since.get(project) ?? Infinity, at));
      }
      return since;
    };

    while (
      budgets.some((budget: LlmCostBudget): boolean => {
        return !budget.spendLastEvaluatedAt;
      })
    ) {
      sweeps++;
      expect(sweeps).toBeLessThanOrEqual(6);
      clock += 15 * 60 * 1000;

      const before: Map<string, number> = waitingSince();
      const deadline: JobDeadline = new JobDeadline();
      let started: number = 0;
      mockedSpanService.executeQuery.mockClear();
      mockedMetricService.executeQuery.mockClear();
      mockedBudgetService.updateOneById.mockClear();
      mockedSpanService.executeQuery.mockImplementation(
        (async (): Promise<unknown> => {
          started++;
          if (started >= PROJECTS_BEFORE_DEADLINE) {
            deadline.end();
          }
          return answer([]);
        }) as never,
      );

      await LlmCostBudgetEvaluator.evaluateAllBudgets({ deadline: deadline });

      const evaluated: Set<string> = new Set(
        stampedBudgetIds().map((id: string): string => {
          return byId.get(id)!.projectId!.toString();
        }),
      );

      // The projects in flight finish, no further one starts.
      expect(evaluated.size).toBeGreaterThanOrEqual(PROJECTS_BEFORE_DEADLINE);
      expect(evaluated.size).toBeLessThan(PROJECTS_BEFORE_DEADLINE + 4);
      // Two reads a project, whatever its number of budgets.
      expect(mockedSpanService.executeQuery).toHaveBeenCalledTimes(
        evaluated.size,
      );
      expect(mockedMetricService.executeQuery).toHaveBeenCalledTimes(
        evaluated.size,
      );

      // No project left out had waited longer than one evaluated.
      let oldestLeft: number = Number.POSITIVE_INFINITY;
      let newestTaken: number = Number.NEGATIVE_INFINITY;
      for (const [project, since] of before) {
        if (evaluated.has(project)) {
          newestTaken = Math.max(newestTaken, since);
        } else {
          oldestLeft = Math.min(oldestLeft, since);
        }
      }
      expect(newestTaken).toBeLessThanOrEqual(oldestLeft);
    }

    // 4,000 projects, 700 and a few a sweep.
    expect(sweeps).toBe(6);

    // Once every budget was reached, the next sweep starts with the first sweep's.
    const before: Map<string, number> = waitingSince();
    const firstSweep: number = Date.UTC(2026, 7, 22, 0, 15, 0);
    clock += 15 * 60 * 1000;
    mockedBudgetService.updateOneById.mockClear();
    const deadline: JobDeadline = new JobDeadline();
    let started: number = 0;
    mockedSpanService.executeQuery.mockImplementation(
      (async (): Promise<unknown> => {
        started++;
        if (started >= 10) {
          deadline.end();
        }
        return answer([]);
      }) as never,
    );

    await LlmCostBudgetEvaluator.evaluateAllBudgets({ deadline: deadline });

    for (const id of stampedBudgetIds()) {
      expect(before.get(byId.get(id)!.projectId!.toString())).toBe(firstSweep);
    }
  }, 120000);
});

describe("LlmCostBudgetEvaluator.resolveSpend — each service from its signal", () => {
  const DAY_START: Date = new Date(Date.UTC(2026, 7, 22, 0, 0, 0));

  beforeEach(() => {
    resetReads();
  });

  async function resolve(budget?: LlmCostBudget): Promise<LlmResolvedSpend> {
    return await LlmCostBudgetEvaluator.resolveSpend({
      budget: budget || makeBudget(),
      dayStart: DAY_START,
      now: NOW,
    });
  }

  test("an app's AI calls: their cost", async () => {
    mockSpanTotals([{ service: APP, costUsd: 42 }]);

    await expect(resolve()).resolves.toEqual({
      spendInUSD: 42,
      source: "spans",
    });
  });

  /*
   * The double-counting guard: an SDK that sends both signals for the same
   * calls (OpenLLMetry) would otherwise read 1041 here, and a budget that
   * fires on spend that never happened is worse than one that misses.
   */
  test("an app that sends both signals counts once, from its calls", async () => {
    mockSpanTotals([{ service: APP, costUsd: 42 }]);
    mockMetricTotals([{ service: APP, value: 999 }]);

    const resolved: LlmResolvedSpend = await resolve();

    expect(resolved).toEqual({ spendInUSD: 42, source: "spans" });
    expect(resolved.spendInUSD).not.toBe(1041);
  });

  /*
   * THE FIX. The metrics were read only when the whole project's calls
   * added up to nothing, so Claude Code's spend vanished from every budget
   * as soon as any app sent a priced call.
   */
  test("a coding tool's usage metrics count beside an app's calls", async () => {
    mockSpanTotals([{ service: APP, costUsd: 42 }]);
    mockMetricTotals([{ service: CLAUDE_CODE, value: 17.5 }]);

    await expect(resolve()).resolves.toEqual({
      spendInUSD: 59.5,
      source: "both",
    });
  });

  test("a metrics-only project counts its metrics", async () => {
    mockMetricTotals([{ service: CLAUDE_CODE, value: 17.5 }]);

    await expect(resolve()).resolves.toEqual({
      spendInUSD: 17.5,
      source: "metrics",
    });
  });

  test("calls with tokens and no price leave the cost to the service's cost metric", async () => {
    mockSpanTotals([{ service: APP, costUsd: 0, inputTokens: 1200 }]);
    mockMetricTotals([{ service: APP, value: 8 }]);

    await expect(resolve()).resolves.toEqual({
      spendInUSD: 8,
      source: "metrics",
    });
  });

  test("Codex's millionths of a USD are scaled before they are added", async () => {
    mockMetricTotals([
      { service: CODEX, metric: "codex.turn.cost_microusd", value: 2500000 },
      { service: CLAUDE_CODE, value: 1.25 },
    ]);

    const resolved: LlmResolvedSpend = await resolve();

    expect(resolved.source).toBe("metrics");
    expect(resolved.spendInUSD).toBeCloseTo(3.75, 10);
  });

  /*
   * Points that name no service are the project's Unknown Service (its id
   * is the project's), one service like any other.
   */
  test("metrics that name no service count as the Unknown Service", async () => {
    const budget: LlmCostBudget = makeBudget();
    mockSpanTotals([{ service: APP, costUsd: 42 }]);
    mockMetricTotals([{ service: budget.projectId!.toString(), value: 5 }]);

    await expect(resolve(budget)).resolves.toEqual({
      spendInUSD: 47,
      source: "both",
    });
  });

  test("reports source 'none' when both reads are empty", async () => {
    await expect(resolve()).resolves.toEqual({ spendInUSD: 0, source: "none" });
  });

  test("calls with no cost and no cost metric are 'none', not 'spans'", async () => {
    mockSpanTotals([{ service: APP, costUsd: 0, inputTokens: 1200 }]);

    await expect(resolve()).resolves.toEqual({ spendInUSD: 0, source: "none" });
  });

  test("a zero metric total still resolves to 'none', not 'metrics'", async () => {
    mockMetricTotals([{ service: CLAUDE_CODE, value: 0 }]);

    await expect(resolve()).resolves.toEqual({ spendInUSD: 0, source: "none" });
  });

  /*
   * Returning 0 on a failed read would silently suppress a real breach.
   * evaluateAllBudgets isolates the failure to the one budget.
   */
  test("propagates a metric-read failure rather than reporting zero spend", async () => {
    mockSpanTotals([{ service: APP, costUsd: 42 }]);
    mockedMetricService.executeQuery.mockRejectedValue(
      new Error("clickhouse timeout") as never,
    );

    await expect(resolve()).rejects.toThrow("clickhouse timeout");
  });

  test("propagates a call-read failure rather than counting the metrics alone", async () => {
    mockMetricTotals([{ service: CLAUDE_CODE, value: 17.5 }]);
    mockedSpanService.executeQuery.mockRejectedValue(
      new Error("span boom") as never,
    );

    await expect(resolve()).rejects.toThrow("span boom");
  });

  test("passes the budget's scope through to both reads", async () => {
    const serviceId: ObjectID = ObjectID.generate();
    mockSpanTotals([{ service: serviceId.toString(), costUsd: 3 }]);

    await resolve(
      makeBudget({
        serviceId: serviceId,
        llmSystem: "openai",
        llmModel: "gpt-4o",
      }),
    );

    const calls: Statement = spanStatement();

    expect(calls.query).toContain("AND primaryEntityId = ");
    expect(values(calls)).toContain(serviceId.toString());
    // The provider under every spelling it is stored as.
    expect(calls.query).toContain("AND llmSystem IN (");
    expect(values(calls)).toContainEqual(["openai", "OpenAI"]);
    expect(calls.query).toContain("AND llmRequestModel = ");
    expect(values(calls)).toContain("gpt-4o");

    const metrics: Statement = metricStatement();

    expect(metrics.query).toContain("AND primaryEntityId = ");
    expect(values(metrics)).toContain(serviceId.toString());
    // The provider under every spelling it is sent as, on either key.
    expect(metrics.query).toContain("attributes['gen_ai.system'] IN (");
    expect(metrics.query).toContain("attributes['gen_ai.provider.name'] IN (");
    expect(values(metrics)).toContainEqual(["openai", "OpenAI"]);
    expect(values(metrics)).toContain("gpt-4o");
  });

  test("an unscoped budget reads every service", async () => {
    mockSpanTotals([{ service: APP, costUsd: 3 }]);

    await resolve();

    for (const statement of [spanStatement(), metricStatement()]) {
      expect(statement.query).not.toContain("AND primaryEntityId = ");
      expect(statement.query).not.toContain("AND primaryEntityId IN (");
      expect(statement.query).not.toContain("AND primaryEntityId NOT IN (");
    }
  });
});

describe("LlmCostBudgetEvaluator.evaluateBudget — metric-sourced spend", () => {
  beforeEach(() => {
    resetReads();
  });

  test("a metrics-only project gets its spend stamped on the budget row", async () => {
    mockMetricTotals([{ service: CLAUDE_CODE, value: 60 }]);

    const budget: LlmCostBudget = makeBudget({ dailyBudgetInUSD: 100 });

    await LlmCostBudgetEvaluator.evaluateBudget({ budget, now: NOW });

    const updateArg: { data: Record<string, unknown> } = mockedBudgetService
      .updateOneById.mock.calls[0]![0] as {
      data: Record<string, unknown>;
    };

    expect(updateArg.data["currentDaySpendInUSD"]).toBe(60);
  });

  test("a metrics-only project publishes the same budget series as a span-backed one", async () => {
    mockMetricTotals([{ service: CLAUDE_CODE, value: 80 }]);

    await LlmCostBudgetEvaluator.evaluateBudget({
      budget: makeBudget({ dailyBudgetInUSD: 100 }),
      now: NOW,
    });

    const rows: Array<Record<string, unknown>> = mockedMetricService
      .insertJsonRows.mock.calls[0]![0] as Array<Record<string, unknown>>;

    expect(rows).toHaveLength(2);
    expect(rows[0]!["name"]).toBe(LLM_BUDGET_SPEND_METRIC_NAME);
    expect(rows[0]!["value"]).toBe(80);
    expect(rows[1]!["name"]).toBe(LLM_BUDGET_PERCENT_METRIC_NAME);
    expect(rows[1]!["value"]).toBe(80);
  });

  /*
   * The published series must stay byte-identical to what a span-backed budget
   * emits — existing monitors filter on oneuptime.llm.budget.id and must not
   * have to learn about the source.
   */
  test("the published series carries no source-specific attribute", async () => {
    mockSpanTotals([{ service: APP, costUsd: 2 }]);
    mockMetricTotals([{ service: CLAUDE_CODE, value: 5 }]);

    const budget: LlmCostBudget = makeBudget();

    await LlmCostBudgetEvaluator.evaluateBudget({ budget, now: NOW });

    const rows: Array<Record<string, unknown>> = mockedMetricService
      .insertJsonRows.mock.calls[0]![0] as Array<Record<string, unknown>>;

    expect(rows[0]!["value"]).toBe(7);

    const attributes: Record<string, string> = rows[0]!["attributes"] as Record<
      string,
      string
    >;

    expect(Object.keys(attributes).sort()).toEqual(
      [LLM_BUDGET_ID_ATTRIBUTE, LLM_BUDGET_NAME_ATTRIBUTE].sort(),
    );
  });

  test("an idle project still stamps zero and publishes its series", async () => {
    await LlmCostBudgetEvaluator.evaluateBudget({
      budget: makeBudget(),
      now: NOW,
    });

    const updateArg: { data: Record<string, unknown> } = mockedBudgetService
      .updateOneById.mock.calls[0]![0] as {
      data: Record<string, unknown>;
    };

    expect(updateArg.data["currentDaySpendInUSD"]).toBe(0);
    expect(mockedMetricService.insertJsonRows).toHaveBeenCalledTimes(1);
  });
});
