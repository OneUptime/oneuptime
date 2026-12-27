import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import AIInsightsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/AIInsights/Insights";
import {
  getAvailableQuickTriageActions,
  InsightQuickTriageAction,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AIInsights/InsightTriageActions";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import AIInsightHumanVerdict from "../../../Types/AI/AIInsightHumanVerdict";
import AIInsightSeverity from "../../../Types/AI/AIInsightSeverity";
import AIInsightStatus from "../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../Types/AI/AIInsightType";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import Toast, { ToastItem } from "../../../UI/Utils/Toast";

let rows: Array<AIInsight> = [];

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: async (request: {
        skip: number;
        limit: number;
      }): Promise<unknown> => {
        return {
          data: rows.slice(request.skip, request.skip + request.limit),
          count: rows.length,
          skip: request.skip,
          limit: request.limit,
        };
      },
      // The status strip's one grouped count (#12442): the insights by status.
      countByGroup: async (): Promise<unknown> => {
        const byStatus: Map<string | null, number> = new Map();

        for (const row of rows as Array<{ status?: string | undefined }>) {
          const status: string | null = row.status || null;
          byStatus.set(status, (byStatus.get(status) || 0) + 1);
        }

        return {
          groups: Array.from(byStatus.entries()).map(
            ([status, count]: [string | null, number]) => {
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

function buildInsight(options: {
  index: number;
  status?: AIInsightStatus;
  verdict?: AIInsightHumanVerdict;
}): AIInsight {
  const insight: AIInsight = new AIInsight();
  insight.id = new ObjectID(
    `00000000-0000-4000-8000-${String(options.index).padStart(12, "0")}`,
  );
  insight.title = `Latency spike in checkout-${options.index}`;
  insight.insightType = AIInsightType.TraceLatencyRegression;
  insight.severity = AIInsightSeverity.High;
  insight.status = options.status || AIInsightStatus.ActionRequired;
  if (options.verdict !== undefined) {
    insight.humanVerdict = options.verdict;
  }
  insight.occurrenceCount = options.index + 2;
  insight.firstSeenAt = new Date("2026-10-01T00:00:00.000Z");
  insight.lastSeenAt = new Date("2026-10-08T11:48:00.000Z");
  return insight;
}

const POST_CALLS: Array<{ url: string; data: JSONObject }> = [];
let failInsightIds: Set<string> = new Set();

function renderInbox(): void {
  render(
    <MemoryRouter>
      <AIInsightsPage
        pageRoute={new Route("/ai/insights")}
        currentProject={null}
        hasPaymentMethod={true}
      />
    </MemoryRouter>,
  );
}

beforeEach(() => {
  POST_CALLS.length = 0;
  failInsightIds = new Set();
  Toast.dismissAll();

  window.history.replaceState(
    window.history.state,
    "",
    "/dashboard/00000000-0000-4000-8000-000000000001/ai/insights",
  );

  rows = [
    buildInsight({ index: 1, status: AIInsightStatus.ActionRequired }),
    buildInsight({ index: 2, status: AIInsightStatus.ActionRequired }),
    buildInsight({
      index: 3,
      status: AIInsightStatus.Dismissed,
      verdict: AIInsightHumanVerdict.Dismissed,
    }),
  ];

  jest
    .spyOn(API, "post")
    .mockImplementation(
      async (
        request: unknown,
      ): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
        const req: JSONObject = request as JSONObject;
        const url: string = String(req["url"]);
        const data: JSONObject = (req["data"] as JSONObject) || {};

        if (url.endsWith("/ai-insight/highlights")) {
          return new HTTPResponse<JSONObject>(
            200,
            { openCount: 2, topFinding: null, newCount: 0, isPartial: false },
            {},
          );
        }

        POST_CALLS.push({ url, data });
        const insightId: string = String(data["insightId"] || "");
        if (failInsightIds.has(insightId)) {
          return new HTTPErrorResponse(500, { message: "Server error" }, {});
        }
        return new HTTPResponse<JSONObject>(200, { insightId }, {});
      },
    );
});

afterEach(() => {
  cleanup();
  Toast.dismissAll();
  jest.restoreAllMocks();
});

describe("AI Insights inline quick-triage & bulk triage", () => {
  test("getAvailableQuickTriageActions returns only valid transitions for each insight state", () => {
    const cases: Array<[AIInsight, Array<InsightQuickTriageAction>]> = [
      [
        buildInsight({ index: 1, status: AIInsightStatus.ActionRequired }),
        ["confirm", "dismiss", "resolve"],
      ],
      [
        buildInsight({
          index: 2,
          status: AIInsightStatus.ActionRequired,
          verdict: AIInsightHumanVerdict.Confirmed,
        }),
        ["dismiss", "resolve"],
      ],
      [
        buildInsight({
          index: 3,
          status: AIInsightStatus.Dismissed,
          verdict: AIInsightHumanVerdict.Dismissed,
        }),
        ["confirm"],
      ],
      [
        buildInsight({
          index: 4,
          status: AIInsightStatus.Resolved,
          verdict: AIInsightHumanVerdict.Confirmed,
        }),
        ["dismiss"],
      ],
    ];

    for (const [insight, expected] of cases) {
      expect(getAvailableQuickTriageActions(insight)).toEqual(expected);
    }
  });

  test("inline quick-triage buttons sit outside links (no nested controls), update optimistically, and support Undo", async () => {
    renderInbox();

    await waitFor(() => {
      expect(
        screen.getByText("Latency spike in checkout-1"),
      ).toBeInTheDocument();
    });

    const rowItems: Array<HTMLElement> =
      screen.getAllByTestId("ai-insight-row");
    expect(rowItems).toHaveLength(3);

    // No checkbox or quick-triage button is ever nested inside an anchor.
    for (const rowItem of rowItems) {
      const checkbox: HTMLElement =
        within(rowItem).getByTestId("ai-insight-select");
      expect(checkbox.closest("a")).toBeNull();
      const quickBar: HTMLElement = within(rowItem).getByTestId(
        "ai-insight-quick-actions",
      );
      expect(quickBar.closest("a")).toBeNull();
      // Visible from md up (not hidden below xl).
      expect(quickBar.className).toContain("md:flex");
      expect(quickBar.className).not.toContain("max-xl:hidden");
    }

    // Row 3 is Dismissed -> only Confirm is offered.
    const dismissedRow: HTMLElement = rowItems[2]!;
    expect(
      within(dismissedRow).getByTestId("ai-insight-quick-confirm"),
    ).toBeInTheDocument();
    expect(
      within(dismissedRow).queryByTestId("ai-insight-quick-dismiss"),
    ).not.toBeInTheDocument();
    expect(
      within(dismissedRow).queryByTestId("ai-insight-quick-resolve"),
    ).not.toBeInTheDocument();

    // Quick-dismiss row 1 -> optimistic update, server POST, Undo toast.
    const firstRow: HTMLElement = rowItems[0]!;
    await act(async () => {
      fireEvent.click(within(firstRow).getByTestId("ai-insight-quick-dismiss"));
    });

    await waitFor(() => {
      expect(
        POST_CALLS.some((call: { url: string; data: JSONObject }) => {
          return (
            call.url.endsWith("/ai-insight/verdict") &&
            call.data["insightId"] === "00000000-0000-4000-8000-000000000001" &&
            call.data["verdict"] === AIInsightHumanVerdict.Dismissed
          );
        }),
      ).toBe(true);
    });

    // After dismissing row 1, Dismiss & Resolve disappear until Undo runs.
    expect(
      within(firstRow).queryByTestId("ai-insight-quick-dismiss"),
    ).not.toBeInTheDocument();

    const toast: ToastItem | undefined = Toast.getToasts().find(
      (item: ToastItem): boolean => {
        return item.dataTestId === "ai-insight-triage-toast";
      },
    );
    expect(toast).toBeDefined();
    expect(toast?.title).toBe("Insight dismissed");
    expect(toast?.action?.title).toBe("Undo");

    // Clicking Undo restores row 1 via /ai-insight/reopen.
    await act(async () => {
      toast?.action?.onClick();
    });

    await waitFor(() => {
      expect(
        POST_CALLS.some((call: { url: string; data: JSONObject }) => {
          return (
            call.url.endsWith("/ai-insight/reopen") &&
            call.data["insightId"] === "00000000-0000-4000-8000-000000000001"
          );
        }),
      ).toBe(true);
    });
    expect(
      within(firstRow).getByTestId("ai-insight-quick-dismiss"),
    ).toBeInTheDocument();
  });

  /*
   * Undo puts back what was there: an insight that was only noted does not
   * come to ask for attention by it (Reopen, a person's own word, does).
   */
  test("Undo of closing noted insights leaves them noted, one by one and together", async () => {
    const reopened: () => Array<JSONObject> = (): Array<JSONObject> => {
      return POST_CALLS.filter((call: { url: string }): boolean => {
        return call.url.endsWith("/ai-insight/reopen");
      }).map((call: { data: JSONObject }): JSONObject => {
        return call.data;
      });
    };
    const undo: (testId: string) => Promise<void> = async (
      testId: string,
    ): Promise<void> => {
      await act(async () => {
        Toast.getToasts()
          .find((item: ToastItem): boolean => {
            return item.dataTestId === testId;
          })
          ?.action?.onClick();
      });
    };
    rows = [
      buildInsight({ index: 1, status: AIInsightStatus.Detected }),
      buildInsight({
        index: 2,
        status: AIInsightStatus.Detected,
        verdict: AIInsightHumanVerdict.Confirmed,
      }),
      buildInsight({ index: 3, status: AIInsightStatus.ActionRequired }),
    ];
    renderInbox();
    await screen.findByText("Latency spike in checkout-1");

    const firstRow: HTMLElement = screen.getAllByTestId("ai-insight-row")[0]!;
    await act(async () => {
      fireEvent.click(within(firstRow).getByTestId("ai-insight-quick-resolve"));
    });
    expect(firstRow).toHaveTextContent("Resolved");
    await undo("ai-insight-triage-toast");
    expect(reopened()).toEqual([
      { insightId: "00000000-0000-4000-8000-000000000001", asNoted: true },
    ]);
    expect(firstRow).toHaveTextContent("Noted");

    POST_CALLS.length = 0;
    fireEvent.click(screen.getByTestId("ai-insights-select-all"));
    await act(async () => {
      fireEvent.click(screen.getByTestId("ai-insights-bulk-dismiss"));
    });
    await undo("ai-insights-bulk-toast");
    await waitFor(() => {
      expect(reopened()).toHaveLength(3);
    });
    expect(
      reopened()
        .map((data: JSONObject): string => {
          return JSON.stringify(data);
        })
        .sort(),
    ).toEqual([
      '{"insightId":"00000000-0000-4000-8000-000000000001","asNoted":true}',
      '{"insightId":"00000000-0000-4000-8000-000000000002","asNoted":true}',
      '{"insightId":"00000000-0000-4000-8000-000000000003"}',
    ]);
    // What a person had confirmed is confirmed again, and still only noted.
    expect(
      POST_CALLS.filter((call: { data: JSONObject }): boolean => {
        return call.data["verdict"] === AIInsightHumanVerdict.Confirmed;
      }).map((call: { data: JSONObject }): unknown => {
        return call.data["insightId"];
      }),
    ).toEqual(["00000000-0000-4000-8000-000000000002"]);
  });

  test("bulk-triage bar dismisses and resolves selected rows via runBulkAction with Undo toast", async () => {
    renderInbox();

    await waitFor(() => {
      expect(
        screen.getByText("Latency spike in checkout-1"),
      ).toBeInTheDocument();
    });

    expect(
      screen.queryByTestId("ai-insights-bulk-bar"),
    ).not.toBeInTheDocument();

    const checkboxes: Array<HTMLElement> =
      screen.getAllByTestId("ai-insight-select");
    fireEvent.click(checkboxes[0]!);
    fireEvent.click(checkboxes[1]!);

    const bulkBar: HTMLElement = screen.getByTestId("ai-insights-bulk-bar");
    expect(bulkBar).toHaveTextContent("2 selected");
    expect(screen.getByTestId("ai-insights-bulk-dismiss")).toHaveTextContent(
      "Dismiss 2",
    );
    expect(screen.getByTestId("ai-insights-bulk-resolve")).toHaveTextContent(
      "Resolve 2",
    );

    await act(async () => {
      fireEvent.click(screen.getByTestId("ai-insights-bulk-resolve"));
    });

    await waitFor(() => {
      const resolveCalls: Array<{ url: string; data: JSONObject }> =
        POST_CALLS.filter((call: { url: string; data: JSONObject }) => {
          return call.url.endsWith("/ai-insight/resolve");
        });
      expect(resolveCalls).toHaveLength(2);
    });

    const bulkToast: ToastItem | undefined = Toast.getToasts().find(
      (item: ToastItem): boolean => {
        return item.dataTestId === "ai-insights-bulk-toast";
      },
    );
    expect(bulkToast).toBeDefined();
    expect(bulkToast?.title).toBe("Resolved 2 insights");
    expect(bulkToast?.action?.title).toBe("Undo");

    await act(async () => {
      bulkToast?.action?.onClick();
    });

    await waitFor(() => {
      const reopenCalls: Array<{ url: string; data: JSONObject }> =
        POST_CALLS.filter((call: { url: string; data: JSONObject }) => {
          return call.url.endsWith("/ai-insight/reopen");
        });
      expect(reopenCalls).toHaveLength(2);
    });
  });

  test("bulk triage rolls back failed rows and reports errors while keeping successful rows", async () => {
    failInsightIds.add("00000000-0000-4000-8000-000000000002");
    renderInbox();

    await waitFor(() => {
      expect(
        screen.getByText("Latency spike in checkout-1"),
      ).toBeInTheDocument();
    });

    const checkboxes: Array<HTMLElement> =
      screen.getAllByTestId("ai-insight-select");
    fireEvent.click(checkboxes[0]!);
    fireEvent.click(checkboxes[1]!);

    await act(async () => {
      fireEvent.click(screen.getByTestId("ai-insights-bulk-dismiss"));
    });

    await waitFor(() => {
      expect(
        Toast.getToasts().some((item: ToastItem): boolean => {
          return item.title === "Could not update 1 insight";
        }),
      ).toBe(true);
    });

    const rowItems: Array<HTMLElement> =
      screen.getAllByTestId("ai-insight-row");
    // Row 1 succeeded (now Dismissed -> no quick dismiss button), Row 2 rolled back (still has quick dismiss).
    expect(
      within(rowItems[0]!).queryByTestId("ai-insight-quick-dismiss"),
    ).not.toBeInTheDocument();
    expect(
      within(rowItems[1]!).getByTestId("ai-insight-quick-dismiss"),
    ).toBeInTheDocument();
  });
});
