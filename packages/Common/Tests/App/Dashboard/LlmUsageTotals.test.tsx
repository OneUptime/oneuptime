import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE USAGE TAB'S TOTALS: calls, input and output tokens, and cost.
 *
 * The totals of the read the breakdown beside them makes of
 * /telemetry/llm/usage (#12276), which counts each service from the signal
 * it sends - an app's AI calls, a coding tool's usage metrics - and each
 * model call once (LlmUsage's and LlmUsageReader's suites pin that
 * arithmetic). The tiles read nothing of their own: a second read of every
 * AI call and usage metric of the range, beside the breakdown's, is what
 * they were. The rules a snapshot would never reveal:
 *
 *  - each figure says where it came from: from AI calls, from usage
 *    metrics, or from both (a coding tool's metrics beside an app's calls);
 *  - no call beside figures from usage metrics says calls come from apps,
 *    rather than reading as a contradiction;
 *  - a figure nothing reported beside usage that is there - calls whose
 *    model has no price, a tool's metrics with a cost and no tokens - is a
 *    dash that says none was reported, never a 0 that claims it was free;
 *  - a FAILED read is a dash that says it could not be loaded, never a 0
 *    nobody measured (#5776: the tiles read 0 tokens beside $852,328).
 */

const getCurrentProjectIdMock: MockFunction = getJestMockFunction();
const fetchUsageMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

// The services the Usage tab names, read as its table lands: none here.
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (...args: Array<unknown>) => {
        return getCurrentProjectIdMock(...args);
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AI/LlmObservabilityReads",
  () => {
    return {
      __esModule: true,
      fetchLlmUsage: (...args: Array<unknown>) => {
        return fetchUsageMock(...args);
      },
    };
  },
);

import LlmUsageBreakdown from "../../../../App/FeatureSet/Dashboard/src/Components/AI/LlmUsageBreakdown";
import LlmUsageTotalsTiles, {
  EMPTY_LLM_USAGE_TOTALS,
  LlmUsageTotals,
  getLlmUsageTotals,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AI/LlmUsageTotals";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import ObjectID from "../../../Types/ObjectID";
import {
  LlmUsageFigures,
  LlmUsageResponse,
  LlmUsageSource,
  emptyLlmUsageFigures,
  emptyLlmUsageResponse,
} from "../../../Types/Telemetry/LlmUsageApi";
import { QUIET_DASH_TEXT } from "../../Helpers/QuietDash";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const RANGE: InBetween<Date> = new InBetween<Date>(
  new Date("2026-10-03T00:00:00.000Z"),
  new Date("2026-10-10T00:00:00.000Z"),
);

function readOf(totals: Partial<LlmUsageFigures>): LlmUsageResponse {
  return {
    ...emptyLlmUsageResponse(),
    totals: { ...emptyLlmUsageFigures(), ...totals },
  };
}

// The totals the breakdown hands the tiles: its read's, or a read that failed.
let served: LlmUsageTotals = EMPTY_LLM_USAGE_TOTALS;

function serve(totals: Partial<LlmUsageFigures> | Error): void {
  served = getLlmUsageTotals(totals instanceof Error ? null : readOf(totals));
}

async function renderTiles(
  options: { isLoading?: boolean } = {},
): Promise<void> {
  await act(async () => {
    render(
      <LlmUsageTotalsTiles
        range={RANGE}
        totals={served}
        isLoading={options.isLoading || false}
      />,
    );
  });
}

function text(testId: string): string {
  return (screen.getByTestId(testId).textContent || "").trim();
}

beforeEach(() => {
  getCurrentProjectIdMock.mockReset();
  fetchUsageMock.mockReset();
  getListMock.mockReset();
  getCurrentProjectIdMock.mockReturnValue(PROJECT_ID);
  getListMock.mockResolvedValue({ data: [], count: 0, skip: 0, limit: 0 });
  served = EMPTY_LLM_USAGE_TOTALS;
});

afterEach(() => {
  cleanup();
});

describe("an instrumented app's AI calls", () => {
  test("calls with their error rate, tokens and cost, from AI calls", async () => {
    serve({
      calls: 200,
      erroredCalls: 3,
      inputTokens: 12_345,
      outputTokens: 678,
      totalTokens: 13_023,
      costUsd: 4.2,
      tokenSource: LlmUsageSource.Calls,
      costSource: LlmUsageSource.Calls,
    });

    await renderTiles();

    // "AI calls", the word the rest of the AI pages use, never "LLM calls".
    expect(screen.getByTestId("llm-usage-totals-calls")).toHaveTextContent(
      "AI calls",
    );
    expect(screen.getByTestId("llm-usage-totals-calls")).not.toHaveTextContent(
      "LLM",
    );
    expect(text("llm-usage-totals-calls-value")).toBe("200");
    expect(text("llm-usage-totals-calls-hint")).toBe("1.5% error rate");
    expect(text("llm-usage-totals-input-value")).toBe("12.3k");
    expect(text("llm-usage-totals-output-value")).toBe("678");
    expect(text("llm-usage-totals-cost-value")).toBe("$4.20");

    for (const tile of ["input", "output", "cost"]) {
      expect(text(`llm-usage-totals-${tile}-hint`)).toBe("From AI calls");
    }
  });

  /*
   * Calls whose model has no price report no cost: "$0" would claim the
   * calls were free. The tile is a dash that says nothing was reported.
   */
  test("calls that report no cost: the cost tile is a dash that says no cost was reported", async () => {
    serve({
      calls: 20,
      inputTokens: 500,
      outputTokens: 50,
      tokenSource: LlmUsageSource.Calls,
    });

    await renderTiles();

    expect(text("llm-usage-totals-cost-value")).toBe(QUIET_DASH_TEXT);
    expect(text("llm-usage-totals-cost-hint")).toBe("No cost reported");
    expect(text("llm-usage-totals-input-value")).toBe("500");
    expect(text("llm-usage-totals-input-hint")).toBe("From AI calls");
  });

  test("calls that report no tokens: the token tiles are dashes that say no tokens were reported", async () => {
    serve({
      calls: 4,
      costUsd: 1.25,
      costSource: LlmUsageSource.Calls,
    });

    await renderTiles();

    for (const tile of ["input", "output"]) {
      expect(text(`llm-usage-totals-${tile}-value`)).toBe(QUIET_DASH_TEXT);
      expect(text(`llm-usage-totals-${tile}-hint`)).toBe("No tokens reported");
    }

    expect(text("llm-usage-totals-cost-value")).toBe("$1.25");
    expect(text("llm-usage-totals-cost-hint")).toBe("From AI calls");
  });
});

describe("a coding tool's usage metrics beside the apps' calls", () => {
  test("the figures say they are from both", async () => {
    serve({
      calls: 1240,
      erroredCalls: 15,
      inputTokens: 5_970_000,
      outputTokens: 816_000,
      costUsd: 72.75,
      tokenSource: LlmUsageSource.Both,
      costSource: LlmUsageSource.Both,
    });

    await renderTiles();

    expect(text("llm-usage-totals-calls-value")).toBe("1,240");
    expect(text("llm-usage-totals-calls-hint")).toBe("1.2% error rate");
    expect(text("llm-usage-totals-input-value")).toBe("6M");
    expect(text("llm-usage-totals-output-value")).toBe("816k");
    expect(text("llm-usage-totals-cost-value")).toBe("$72.75");
    expect(text("llm-usage-totals-input-hint")).toBe(
      "From AI calls and usage metrics",
    );
    expect(text("llm-usage-totals-cost-hint")).toBe(
      "From AI calls and usage metrics",
    );
  });

  test("tokens from the calls, cost from a cost metric: each says its own", async () => {
    serve({
      calls: 20,
      inputTokens: 500,
      outputTokens: 50,
      costUsd: 7.25,
      tokenSource: LlmUsageSource.Calls,
      costSource: LlmUsageSource.Metrics,
    });

    await renderTiles();

    expect(text("llm-usage-totals-input-hint")).toBe("From AI calls");
    expect(text("llm-usage-totals-cost-hint")).toBe("From usage metrics");
    expect(text("llm-usage-totals-calls-hint")).toBe("0% error rate");
  });
});

describe("a coding-assistant fleet (usage metrics only)", () => {
  /*
   * The customer's Usage tab read "LLM calls 0" beside a cost from usage
   * metrics: the 0 is the apps', and the tile says so.
   */
  test("no call beside figures from usage metrics: the calls tile says calls come from apps", async () => {
    serve({
      inputTokens: 5000,
      outputTokens: 1200,
      costUsd: 41.5,
      tokenSource: LlmUsageSource.Metrics,
      costSource: LlmUsageSource.Metrics,
    });

    await renderTiles();

    expect(text("llm-usage-totals-calls-value")).toBe("0");
    expect(text("llm-usage-totals-calls-hint")).toBe(
      "AI calls come from your apps",
    );
    expect(text("llm-usage-totals-input-value")).toBe("5k");
    expect(text("llm-usage-totals-input-hint")).toBe("From usage metrics");
    expect(text("llm-usage-totals-cost-value")).toBe("$41.50");
    expect(text("llm-usage-totals-cost-hint")).toBe("From usage metrics");
  });

  test("a tool whose metrics count cost and no tokens: the token tiles say none were reported", async () => {
    serve({
      costUsd: 12.5,
      costSource: LlmUsageSource.Metrics,
    });

    await renderTiles();

    expect(text("llm-usage-totals-calls-hint")).toBe(
      "AI calls come from your apps",
    );
    expect(text("llm-usage-totals-input-value")).toBe(QUIET_DASH_TEXT);
    expect(text("llm-usage-totals-input-hint")).toBe("No tokens reported");
    expect(text("llm-usage-totals-cost-value")).toBe("$12.50");
    expect(text("llm-usage-totals-cost-hint")).toBe("From usage metrics");
  });

  /*
   * No usage at all: the 0s are simply true, and no tile adds a word - not
   * "No cost reported" over usage that is not there.
   */
  test("no call and nothing from metrics either: the tiles read 0 and add nothing", async () => {
    serve({});

    await renderTiles();

    expect(text("llm-usage-totals-calls-value")).toBe("0");
    expect(text("llm-usage-totals-input-value")).toBe("0");
    expect(text("llm-usage-totals-cost-value")).toBe("$0");

    for (const tile of ["calls", "input", "output", "cost"]) {
      expect(
        screen.queryByTestId(`llm-usage-totals-${tile}-hint`),
      ).not.toBeInTheDocument();
    }
  });
});

describe("the breakdown's read (#12276)", () => {
  /*
   * THE REGRESSION (#12276): the tiles read /telemetry/llm/usage on their
   * own, a second scan of every AI call and usage metric of the range
   * beside the breakdown's - the same totals, read twice.
   */
  test("the tiles read nothing of their own", async () => {
    serve({ calls: 3, costUsd: 1.5, costSource: LlmUsageSource.Calls });

    await renderTiles();

    expect(text("llm-usage-totals-calls-value")).toBe("3");
    expect(fetchUsageMock).not.toHaveBeenCalled();
  });

  test("the totals of a read, as read", () => {
    const read: LlmUsageResponse = readOf({
      calls: 3,
      erroredCalls: 1,
      inputTokens: 40,
      costUsd: 1.5,
      tokenSource: LlmUsageSource.Calls,
      costSource: LlmUsageSource.Calls,
    });

    expect(getLlmUsageTotals(read)).toEqual({
      figures: read.totals,
      failed: false,
    });
  });

  test("a read that failed: no figure, and failed", () => {
    expect(getLlmUsageTotals(null)).toEqual({ figures: null, failed: true });
  });

  test("while the range's totals are read, no tile shows a figure or a hint", async () => {
    await renderTiles({ isLoading: true });

    for (const tile of ["calls", "input", "output", "cost"]) {
      expect(
        screen.queryByTestId(`llm-usage-totals-${tile}-value`),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByTestId(`llm-usage-totals-${tile}-hint`),
      ).not.toBeInTheDocument();
    }

    // The labels stay: what is loading is said.
    expect(screen.getByTestId("llm-usage-totals-calls")).toHaveTextContent(
      "AI calls",
    );
  });

  /*
   * The tab whole - the breakdown and the tiles above it, neither stubbed:
   * one read of the usage route draws both, and another dimension is one
   * more read, never two.
   */
  test("on the Usage tab, one read draws the table and the tiles", async () => {
    fetchUsageMock.mockImplementation(() => {
      return Promise.resolve(
        readOf({
          calls: 12,
          erroredCalls: 3,
          inputTokens: 4_200,
          costUsd: 2.5,
          tokenSource: LlmUsageSource.Calls,
          costSource: LlmUsageSource.Calls,
        }),
      );
    });

    await act(async () => {
      render(
        <MemoryRouter>
          <LlmUsageBreakdown />
        </MemoryRouter>,
      );
    });

    expect(fetchUsageMock).toHaveBeenCalledTimes(1);
    expect(text("llm-usage-totals-calls-value")).toBe("12");
    expect(text("llm-usage-totals-calls-hint")).toBe("25% error rate");
    expect(text("llm-usage-totals-cost-value")).toBe("$2.50");

    await act(async () => {
      fireEvent.click(
        within(
          screen.getByRole("group", { name: "Usage dimension" }),
        ).getByRole("button", { name: "Model" }),
      );
    });

    expect(fetchUsageMock).toHaveBeenCalledTimes(2);
    expect(text("llm-usage-totals-calls-value")).toBe("12");
  });

  // No project, so nothing was read: a dash on each tile, and no reason.
  test("nothing read: a dash on each tile, saying nothing", async () => {
    await renderTiles();

    for (const tile of ["calls", "input", "output", "cost"]) {
      expect(text(`llm-usage-totals-${tile}-value`)).toBe(QUIET_DASH_TEXT);
      expect(
        screen.queryByTestId(`llm-usage-totals-${tile}-hint`),
      ).not.toBeInTheDocument();
    }
  });
});

describe("a read that failed", () => {
  /*
   * THE REGRESSION (#5776): a failed read showed 0 input and 0 output
   * tokens - a figure nobody measured - beside the cost.
   */
  test("is a dash on every tile, and says it could not be loaded", async () => {
    serve(new Error("Timeout exceeded"));

    await renderTiles();

    for (const tile of ["calls", "input", "output", "cost"]) {
      expect(text(`llm-usage-totals-${tile}-value`)).toBe(QUIET_DASH_TEXT);
      expect(text(`llm-usage-totals-${tile}-hint`)).toBe("Could not be loaded");
    }

    expect(served).toEqual({ figures: null, failed: true });
  });
});
