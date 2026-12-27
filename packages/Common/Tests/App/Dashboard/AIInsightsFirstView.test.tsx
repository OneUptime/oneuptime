import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import React from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * What the insights list opens with, driven through the real page: AI
 * Insights itself with what asks for attention, a product's own list with all
 * of its insights. What does not ask is counted on its tile, one click away,
 * and each row says why it does not.
 */

interface ListRequest {
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  skip: number;
  limit: number;
}

interface InsightRow {
  status?: string | undefined;
  severity?: string | undefined;
}

let rows: Array<InsightRow> = [];
let listRequests: Array<ListRequest> = [];
let answerCounts: () => Promise<void>;

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  // The rows a query of the page keeps, as the server keeps them.
  const kept: (query: Record<string, unknown>) => Array<InsightRow> = (
    query: Record<string, unknown>,
  ): Array<InsightRow> => {
    return rows.filter((row: InsightRow): boolean => {
      return (
        (!query["status"] || row.status === query["status"]) &&
        (!query["severity"] || row.severity === query["severity"])
      );
    });
  };

  return {
    __esModule: true,
    default: {
      getList: async (request: ListRequest): Promise<unknown> => {
        listRequests.push(request);
        const found: Array<InsightRow> = kept(request.query);

        return {
          data: found.slice(request.skip, request.skip + request.limit),
          count: found.length,
          skip: request.skip,
          limit: request.limit,
        };
      },
      countByGroup: async (request: ListRequest): Promise<unknown> => {
        await answerCounts();
        const byStatus: Map<string, number> = new Map();

        for (const row of kept(request.query)) {
          byStatus.set(row.status!, (byStatus.get(row.status!) || 0) + 1);
        }

        return {
          groups: Array.from(byStatus.entries()).map(
            ([status, count]: [string, number]) => {
              return { values: { status: status }, count: count };
            },
          ),
          hasMore: false,
        };
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

import AIInsightsPage, {
  AIInsightsInboxScope,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/AIInsights/Insights";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import AIInsightSeverity from "../../../Types/AI/AIInsightSeverity";
import AIInsightStatus from "../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../Types/AI/AIInsightType";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";

const NOTHING_ASKS: string = "Nothing needs your attention";

function insight(
  title: string,
  severity: AIInsightSeverity,
  status: AIInsightStatus,
): AIInsight {
  const row: AIInsight = new AIInsight();
  row.id = ObjectID.generate();
  row.title = title;
  row.insightType = AIInsightType.LogErrorPattern;
  row.severity = severity;
  row.status = status;
  row.occurrenceCount = 1;
  row.firstSeenAt = new Date("2026-10-08T11:00:00.000Z");
  row.lastSeenAt = new Date("2026-10-08T11:48:00.000Z");
  return row;
}

const ASKS: AIInsight = insight(
  "checkout fails",
  AIInsightSeverity.High,
  AIInsightStatus.ActionRequired,
);
const CAN_WAIT: AIInsight = insight(
  "a noisy log",
  AIInsightSeverity.Low,
  AIInsightStatus.Detected,
);
const SHORT_LIVED: AIInsight = insight(
  "connection refused",
  AIInsightSeverity.High,
  AIInsightStatus.Detected,
);
const EXPECTED: AIInsight = insight(
  "a refused sign-in",
  AIInsightSeverity.Medium,
  AIInsightStatus.Detected,
);
EXPECTED.classification = "expected-denial";
const CLOSED: AIInsight = insight(
  "an old failure",
  AIInsightSeverity.Medium,
  AIInsightStatus.Resolved,
);

const PRODUCT: AIInsightsInboxScope = {
  insightTypes: [AIInsightType.LogErrorPattern, AIInsightType.LogNoisyPattern],
  viewPage: PageMap.AI_INSIGHT_VIEW,
  settingsPage: PageMap.AI_INSIGHTS_SETTINGS,
  intro: "What OneUptime finds in your logs.",
  emptyTitle: "No insights yet",
  emptyDescription: "They come once logs arrive.",
};

function setUrl(search: string): void {
  window.history.replaceState(
    window.history.state,
    "",
    `/dashboard/00000000-0000-4000-8000-000000000001/ai-insights${search}`,
  );
}

function renderPage(scope?: AIInsightsInboxScope): void {
  render(
    <MemoryRouter>
      <AIInsightsPage {...({ scope: scope } as any)} />
    </MemoryRouter>,
  );
}

function tile(name: RegExp): HTMLElement {
  return screen.getByRole("radio", { name: name });
}

function shownTitles(): Array<string> {
  return screen
    .queryAllByTestId("ai-insight-row")
    .map((row: HTMLElement): string => {
      return row.querySelector("a")!.textContent || "";
    });
}

async function expectTitles(titles: Array<string>): Promise<void> {
  await waitFor(() => {
    expect(shownTitles()).toEqual(titles);
  });
}

beforeEach(() => {
  rows = [ASKS, CAN_WAIT, SHORT_LIVED, CLOSED];
  listRequests = [];
  answerCounts = async (): Promise<void> => {};
  setUrl("");
  jest.spyOn(API, "post").mockImplementation(async (): Promise<any> => {
    return new HTTPResponse<JSONObject>(200, { openCount: 0 }, {});
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("AI Insights opens with what asks for attention", () => {
  test("the most severe first, with every other insight counted on its tile", async () => {
    renderPage();
    await expectTitles(["checkout fails"]);

    expect(listRequests).toHaveLength(1);
    expect(listRequests[0]).toMatchObject({
      query: { status: "ActionRequired" },
      sort: { severity: SortOrder.Descending },
    });
    expect(tile(/Needs Attention/)).toHaveAttribute("aria-checked", "true");
    await waitFor(() => {
      expect(
        screen.getAllByRole("radio").map((item: HTMLElement) => {
          return item.textContent;
        }),
      ).toEqual([
        "All insights4",
        "Needs Attention1",
        "Noted2",
        "Fix task0",
        "Resolved1",
        "Dismissed0",
      ]);
    });
    expect(window.location.search).toBe("");
    // The view a page opens with is no filter to clear.
    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();
  });

  test("what is noted is one click away, and each row says why it does not ask", async () => {
    rows = [ASKS, CAN_WAIT, SHORT_LIVED, EXPECTED];
    renderPage();
    await expectTitles(["checkout fails"]);

    await act(async () => {
      fireEvent.click(tile(/Noted/));
    });
    await expectTitles([
      "a noisy log",
      "connection refused",
      "a refused sign-in",
    ]);

    const reasons: Array<string> = [
      "Can wait",
      "Short-lived so far",
      "Expected",
    ];
    for (const [index, row] of screen
      .getAllByTestId("ai-insight-row")
      .entries()) {
      expect(
        reasons.filter((reason: string): boolean => {
          return (row.textContent || "").includes(reason);
        }),
      ).toEqual([reasons[index]]);
    }
    // What a row says it by is read with it.
    expect(listRequests[listRequests.length - 1]!.select).toMatchObject({
      severity: true,
      classification: true,
      humanVerdictAt: true,
    });
    expect(window.location.search).toBe("?status=Detected");
  });

  test("the reason is said of what is noted alone", async () => {
    rows = [
      ASKS,
      insight("a slow query", AIInsightSeverity.Low, AIInsightStatus.Resolved),
    ];
    setUrl("?status=All");
    renderPage();
    await expectTitles(["checkout fails", "a slow query"]);

    expect(document.body).not.toHaveTextContent("Can wait");
    expect(document.body).not.toHaveTextContent("Short-lived so far");
  });
});

describe("the address says which insights are shown", () => {
  test("every one of them, said out loud, and read back", async () => {
    renderPage();
    await expectTitles(["checkout fails"]);
    await act(async () => {
      fireEvent.click(tile(/All insights/));
    });
    await expectTitles([
      "checkout fails",
      "a noisy log",
      "connection refused",
      "an old failure",
    ]);
    expect(window.location.search).toBe("?status=All");
    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();

    cleanup();
    renderPage();
    await expectTitles([
      "checkout fails",
      "a noisy log",
      "connection refused",
      "an old failure",
    ]);
  });

  test("a link of before that narrows by something else still means every status", async () => {
    setUrl("?severity=High");
    renderPage();

    await expectTitles(["checkout fails", "connection refused"]);
    expect(tile(/All insights/)).toHaveAttribute("aria-checked", "true");
    expect(window.location.search).toBe("?severity=High");
  });

  test("what asks, narrowed by something else, says both", async () => {
    setUrl("?status=ActionRequired&severity=High");
    renderPage();

    await expectTitles(["checkout fails"]);
    expect(tile(/Needs Attention/)).toHaveAttribute("aria-checked", "true");
    expect(window.location.search).toBe("?status=ActionRequired&severity=High");
  });

  test("Clear takes every filter away and shows everything OneUptime found", async () => {
    setUrl("?status=ActionRequired&severity=Low");
    renderPage();
    await screen.findByText("No insights match your filters");

    await act(async () => {
      fireEvent.click(
        screen.getAllByRole("button", { name: /Clear Filters/ })[0]!,
      );
    });
    await waitFor(() => {
      expect(shownTitles()).toHaveLength(4);
    });
    expect(window.location.search).toBe("?status=All");
  });
});

describe("when nothing asks for attention", () => {
  test("the page says so, and opens what was noted", async () => {
    rows = [CAN_WAIT, SHORT_LIVED];
    renderPage();
    await screen.findByText(NOTHING_ASKS);

    expect(
      screen.getByText(
        "Problems that last come here, the most severe first. What can wait, and what came and went, is under Noted.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText("No insights yet")).toBeNull();
    expect(screen.queryByText("No insights match your filters")).toBeNull();

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Show Noted" }));
    });
    await expectTitles(["a noisy log", "connection refused"]);
    expect(tile(/Noted/)).toHaveAttribute("aria-checked", "true");
  });

  test("with nothing noted there is nothing to open", async () => {
    rows = [CLOSED];
    renderPage();
    await screen.findByText(NOTHING_ASKS);

    expect(screen.queryByRole("button", { name: "Show Noted" })).toBeNull();
    expect(screen.queryByTestId("ai-insights-first-run")).toBeNull();
  });

  test("while it is not known whether there is any insight the list is loading", async () => {
    let letCount: () => void = (): void => {};
    const counted: Promise<void> = new Promise<void>((resolve: () => void) => {
      letCount = resolve;
    });
    answerCounts = async (): Promise<void> => {
      await counted;
    };
    rows = [];
    renderPage();
    await waitFor(() => {
      expect(listRequests).toHaveLength(1);
    });
    await act(async () => {});

    expect(screen.getByText("Loading insights…")).toBeInTheDocument();
    expect(screen.queryByText(NOTHING_ASKS)).toBeNull();

    await act(async () => {
      letCount();
    });
    expect(
      await screen.findByTestId("ai-insights-first-run"),
    ).toBeInTheDocument();
  });

  test("counts that cannot be read hold nothing up", async () => {
    answerCounts = async (): Promise<void> => {
      throw new Error("down");
    };
    rows = [CAN_WAIT];
    renderPage();

    await screen.findByText(NOTHING_ASKS);
    expect(screen.queryByRole("button", { name: "Show Noted" })).toBeNull();
  });
});

describe("a product's own list opens with all of its insights", () => {
  test("the last seen first, as it always did", async () => {
    renderPage(PRODUCT);
    await expectTitles([
      "checkout fails",
      "a noisy log",
      "connection refused",
      "an old failure",
    ]);

    expect(listRequests[0]).toMatchObject({
      sort: { lastSeenAt: SortOrder.Descending },
    });
    expect(listRequests[0]!.query).not.toHaveProperty("status");
    expect(tile(/All insights/)).toHaveAttribute("aria-checked", "true");
    expect(window.location.search).toBe("");
  });

  test("with no insight it is empty, not quiet", async () => {
    rows = [];
    renderPage(PRODUCT);

    expect(await screen.findByText("No insights yet")).toBeInTheDocument();
    expect(screen.queryByText(NOTHING_ASKS)).toBeNull();
  });
});
