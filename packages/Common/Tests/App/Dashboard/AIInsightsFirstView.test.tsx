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
  evidence?: { relatedTo?: string | undefined } | undefined;
}

let rows: Array<InsightRow> = [];
let listRequests: Array<ListRequest> = [];
// The reads of what waits behind the rows shown.
let relatedRequests: Array<ListRequest> = [];
let answerCounts: () => Promise<void>;
let answerRelated: () => Promise<void>;

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  // The rows a query of the page keeps, as the server keeps them.
  const kept: (query: Record<string, unknown>) => Array<InsightRow> = (
    query: Record<string, unknown>,
  ): Array<InsightRow> => {
    const evidence: { relatedTo: { values: Array<string> } } | undefined =
      query["evidence"] as { relatedTo: { values: Array<string> } } | undefined;

    return rows.filter((row: InsightRow): boolean => {
      return (
        (!query["status"] || row.status === query["status"]) &&
        (!query["severity"] || row.severity === query["severity"]) &&
        (!evidence ||
          evidence.relatedTo.values.includes(row.evidence?.relatedTo || ""))
      );
    });
  };

  return {
    __esModule: true,
    default: {
      getList: async (request: ListRequest): Promise<unknown> => {
        if (request.query["evidence"]) {
          relatedRequests.push(request);
          await answerRelated();
        } else {
          listRequests.push(request);
        }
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
  relatedRequests = [];
  answerCounts = async (): Promise<void> => {};
  answerRelated = async (): Promise<void> => {};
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
      evidence: true,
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

describe("one cause takes one row", () => {
  const SLOW: AIInsight = insight(
    "search is slow",
    AIInsightSeverity.Medium,
    AIInsightStatus.ActionRequired,
  );

  // Found together with `first`, and only noted.
  function behind(title: string, first: AIInsight): AIInsight {
    const waits: AIInsight = insight(
      title,
      AIInsightSeverity.Medium,
      AIInsightStatus.Detected,
    );
    waits.evidence = { relatedTo: first.id!.toString() };
    return waits;
  }

  function shownCounts(): Array<string | null> {
    return screen
      .getAllByTestId("ai-insight-row")
      .map((row: HTMLElement): string | null => {
        return (
          row.querySelector('[data-testid="ai-insight-related-count"]')
            ?.textContent || null
        );
      });
  }

  test("the row says how many insights wait behind it", async () => {
    rows = [
      ASKS,
      SLOW,
      insight(
        "logins fail",
        AIInsightSeverity.Medium,
        AIInsightStatus.ActionRequired,
      ),
      behind("checkout logs errors", ASKS),
      behind("orders are slow", ASKS),
      behind("search logs errors", SLOW),
      SHORT_LIVED,
    ];
    renderPage();
    await expectTitles(["checkout fails", "search is slow", "logins fail"]);

    await waitFor(() => {
      expect(shownCounts()).toEqual(["+2 related", "+1 related", null]);
    });
    // One read for all the rows shown, of nothing but what they are behind.
    expect(relatedRequests).toHaveLength(1);
    expect(relatedRequests[0]).toMatchObject({
      query: {
        status: "Detected",
        evidence: {
          relatedTo: {
            values: rows.slice(0, 3).map((row: InsightRow): string => {
              return (row as AIInsight).id!.toString();
            }),
          },
        },
      },
      select: { evidence: true },
    });
    expect(Object.keys(relatedRequests[0]!.select)).toEqual(["evidence"]);
  });

  test("what waits is noted, and says why it does not ask", async () => {
    rows = [ASKS, behind("checkout logs errors", ASKS)];
    setUrl("?status=Detected");
    renderPage();
    await expectTitles(["checkout logs errors"]);

    expect(screen.getByTestId("ai-insight-row")).toHaveTextContent(
      "Same cause as another",
    );
    expect(document.body).not.toHaveTextContent("Short-lived so far");
  });

  test("Load More reads what waits behind the rows it brings", async () => {
    const many: Array<AIInsight> = Array.from(
      { length: 21 },
      (_: unknown, index: number): AIInsight => {
        return insight(
          `finding ${index}`,
          AIInsightSeverity.Medium,
          AIInsightStatus.ActionRequired,
        );
      },
    );
    rows = [
      ...many,
      behind("behind the first", many[0]!),
      behind("behind the last", many[20]!),
    ];
    renderPage();
    await waitFor(() => {
      expect(shownTitles()).toHaveLength(20);
    });

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /Load More/ }));
    });
    await waitFor(() => {
      expect(shownCounts()).toEqual([
        "+1 related",
        ...Array.from({ length: 19 }, () => {
          return null;
        }),
        "+1 related",
      ]);
    });
    expect(
      relatedRequests.map((request: ListRequest): number => {
        return (
          request.query["evidence"] as { relatedTo: { values: Array<string> } }
        ).relatedTo.values.length;
      }),
    ).toEqual([20, 1]);
  });

  test("nothing is read behind an empty list, and a failed read holds nothing up", async () => {
    rows = [];
    renderPage(PRODUCT);
    await screen.findByText("No insights yet");
    expect(relatedRequests).toHaveLength(0);

    cleanup();
    answerRelated = async (): Promise<void> => {
      throw new Error("down");
    };
    rows = [ASKS, behind("checkout logs errors", ASKS)];
    renderPage();
    await expectTitles(["checkout fails"]);
    await waitFor(() => {
      expect(relatedRequests).toHaveLength(1);
    });
    await act(async () => {});

    expect(shownTitles()).toEqual(["checkout fails"]);
    expect(shownCounts()).toEqual([null]);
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
