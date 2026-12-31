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
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import Route from "../../../Types/API/Route";
import {
  DataIssueOutcome,
  DataObservabilityIssuesRequest,
  DataObservabilityIssuesResponse,
  DataObservabilityOverview,
  MAX_DATA_OBSERVABILITY_ISSUES_PAGE,
} from "../../../Types/DataObservability/DataObservabilityApiTypes";
import {
  DataAttentionItem,
  DataAttentionKind,
  EMPTY_DATA_OBSERVABILITY_SETUP,
} from "../../../Types/DataObservability/DataObservabilityAttention";
import ObjectID from "../../../Types/ObjectID";
import {
  BULK_ROW_COUNT_TEST_ID,
  BULK_ROW_SELECT_ALL_TEST_ID,
} from "../../../UI/Components/BulkUpdate/BulkUpdateForm";
import { REFRESH_SIDEBAR_COUNT_EVENT } from "../../../UI/Components/SideMenu/SideMenuCountRefresh";
import { EMPTY_TABLE_CLEAR_FILTERS_TEST_ID } from "../../../UI/Components/Table/TableEmptyStateBuilders";
import GlobalEvents from "../../../UI/Utils/GlobalEvents";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import Toast, { ToastItem } from "../../../UI/Utils/Toast";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import {
  ATTENTION_CHANGE_TEST_ID,
  ATTENTION_DISMISSED_BY_TEST_ID,
  ATTENTION_ITEM_TEST_ID,
  ATTENTION_SELECT_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/AttentionItemList";
import DataObservabilityApi from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataObservabilityApi";
import { DISMISSED_FOR_EVERYONE } from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/IssueActions";
import {
  DATA_OBSERVABILITY_ISSUES_LIST_ID,
  getIssuesRoute,
} from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/IssuesCopy";
import { NEEDS_ATTENTION_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/OverviewNeedsAttention";
import DataObservabilityIssuesPage, {
  ISSUES_BULK_TEST_ID,
  ISSUES_SELECT_PAGE_TEST_ID,
  ISSUES_VIEW_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/Issues";
import DataObservabilityOverviewPage from "../../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/Overview";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
        i18n: { language: "en" },
      };
    },
  };
});

jest.setTimeout(60000);

/*
 * DISMISSING WHAT NOBODY NEEDS TO ACT ON (#14495).
 *
 * One issue from its row, the ticked ones or every one that matches from
 * Bulk Actions - on the Issues page, and one at a time in the Overview's
 * card. The project's issues are kept here as the server keeps them, so what
 * a page shows next is what it reads.
 */

const ISSUES_PATH: string = `/dashboard/${PROJECT_ID}/data-observability/issues`;
const NOT_ALLOWED: string = "Ask a Project Admin for the role.";

const pageProps: PageComponentProps = {
  pageRoute: new Route(ISSUES_PATH),
  currentProject: null,
  hasPaymentMethod: false,
} as unknown as PageComponentProps;

// A late table, by its number: "table_1".
function lateTable(number: number): DataAttentionItem {
  const table: string = `10000000-0000-4000-8000-${String(number).padStart(12, "0")}`;

  return {
    id: `Table Late:${table}`,
    kind: DataAttentionKind.TableLate,
    name: `table_${number}`,
    where: "orders-db",
    message: null,
    overdueBySeconds: 3600,
    since: null,
    dataStoreId: null,
    dataAssetId: table,
    dataPipelineId: null,
    dataCheckId: null,
    dataProductId: null,
    dataReconciliationId: null,
    alert: null,
    dismissal: null,
  };
}

// The project: what needs someone, and what somebody dismissed.
let open: Array<DataAttentionItem>;
let dismissed: Array<DataAttentionItem>;
let requests: Array<DataObservabilityIssuesRequest>;
let changes: Array<{ isDismissed: boolean; issueIds: Array<string> }>;
// What the server says of an issue it leaves as it is.
let outcomes: Record<string, DataIssueOutcome>;
let gate: PermissionGateResult;
let countsRefreshed: number;

function countRefresh(): void {
  countsRefreshed++;
}

function getIssues(
  request: DataObservabilityIssuesRequest,
): DataObservabilityIssuesResponse {
  requests.push(request);

  const all: Array<DataAttentionItem> = request.isDismissed ? dismissed : open;
  const matching: Array<DataAttentionItem> = all.filter(
    (item: DataAttentionItem): boolean => {
      return !request.kinds || request.kinds.includes(item.kind);
    },
  );
  const skip: number = request.skip || 0;
  const limit: number = request.limit || 25;

  return {
    items: matching.slice(skip, skip + limit),
    count: matching.length,
    totalCount: all.length,
    dismissedCount: dismissed.length,
    skip: skip,
    limit: limit,
    stores: [],
    owners: [],
  };
}

function changeIssues(change: {
  isDismissed: boolean;
  issueIds: Array<string>;
}): Record<string, DataIssueOutcome> {
  changes.push(change);

  const answer: Record<string, DataIssueOutcome> = {};

  for (const id of change.issueIds) {
    answer[id] = outcomes[id] || DataIssueOutcome.Changed;
  }

  const isMoved: (item: DataAttentionItem) => boolean = (
    item: DataAttentionItem,
  ): boolean => {
    return answer[item.id!] === DataIssueOutcome.Changed;
  };
  const isKept: (item: DataAttentionItem) => boolean = (
    item: DataAttentionItem,
  ): boolean => {
    return !isMoved(item);
  };

  if (change.isDismissed) {
    dismissed = [
      ...dismissed,
      ...open.filter(isMoved).map((item: DataAttentionItem) => {
        return {
          ...item,
          dismissal: { at: new Date().toISOString(), by: "Ada" },
        };
      }),
    ];
    open = open.filter(isKept);
  } else {
    open = [
      ...open,
      ...dismissed.filter(isMoved).map((item: DataAttentionItem) => {
        return { ...item, dismissal: null };
      }),
    ];
    dismissed = dismissed.filter(isKept);
  }

  return answer;
}

beforeEach(() => {
  goTo(ISSUES_PATH);
  open = [lateTable(1), lateTable(2), lateTable(3)];
  dismissed = [];
  requests = [];
  changes = [];
  outcomes = {};
  gate = { isAllowed: true };
  countsRefreshed = 0;

  GlobalEvents.addEventListener(REFRESH_SIDEBAR_COUNT_EVENT, countRefresh);
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  jest.spyOn(PermissionGate, "check").mockImplementation(() => {
    return gate;
  });
  jest
    .spyOn(DataObservabilityApi, "getIssues")
    .mockImplementation(async (request: DataObservabilityIssuesRequest) => {
      return getIssues(request);
    });
  jest
    .spyOn(DataObservabilityApi, "changeIssues")
    .mockImplementation(
      async (change: { isDismissed: boolean; issueIds: Array<string> }) => {
        return changeIssues(change);
      },
    );
  for (const read of [
    "getQuality",
    "getWatchedTables",
    "getSourceSuggestions",
  ] as const) {
    getJestSpyOn(DataObservabilityApi, read).mockRejectedValue(
      new Error("not stubbed") as never,
    );
  }
  jest
    .spyOn(DataObservabilityApi, "getOverview")
    .mockImplementation(async () => {
      return {
        storeCount: 1,
        attention: open.slice(0, 2),
        attentionCount: open.length,
        dismissedAttentionCount: dismissed.length,
        stores: [],
        setup: EMPTY_DATA_OBSERVABILITY_SETUP,
      } as unknown as DataObservabilityOverview;
    });
  getJestSpyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 500,
  } as never);
});

afterEach(() => {
  GlobalEvents.removeEventListener(REFRESH_SIDEBAR_COUNT_EVENT, countRefresh);
  cleanup();
  Toast.dismissAll();
  jest.restoreAllMocks();
});

async function openPage(page: React.ReactElement): Promise<void> {
  await act(async () => {
    render(<MemoryRouter>{page}</MemoryRouter>);
  });
}

async function openIssues(): Promise<void> {
  await openPage(<DataObservabilityIssuesPage {...pageProps} />);
}

const TABLE_NAME: RegExp = /table_\d+/;

// The rows on screen, by the name each shows.
function rows(): Array<string> {
  return screen
    .queryAllByTestId(ATTENTION_ITEM_TEST_ID)
    .map((row: HTMLElement): string => {
      return TABLE_NAME.exec(row.textContent || "")?.[0] || "";
    });
}

function row(name: string): HTMLElement {
  return screen
    .getAllByTestId(ATTENTION_ITEM_TEST_ID)
    .find((one: HTMLElement): boolean => {
      return Boolean(within(one).queryByText(name));
    })!;
}

async function pressIn(name: string): Promise<void> {
  await act(async () => {
    fireEvent.click(within(row(name)).getByTestId(ATTENTION_CHANGE_TEST_ID));
  });
}

function lastToast(): ToastItem {
  const toasts: ReadonlyArray<ToastItem> = Toast.getToasts();

  return toasts[toasts.length - 1]!;
}

async function choose(action: string): Promise<void> {
  fireEvent.click(screen.getByRole("button", { name: "Bulk Actions" }));
  await act(async () => {
    fireEvent.click(screen.getByRole("menuitem", { name: action }));
  });
}

async function closeResult(): Promise<void> {
  await act(async () => {
    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Close" }),
    );
  });
}

describe("one issue, from its row", () => {
  test("Dismiss hides it at once, says so with the way back, and the list and the counts are read again", async () => {
    await openIssues();

    expect(within(row("table_2")).getByRole("button")).toHaveTextContent(
      "Dismiss",
    );
    await pressIn("table_2");

    expect(changes).toEqual([
      { isDismissed: true, issueIds: [lateTable(2).id] },
    ]);
    expect(rows()).toEqual(["table_1", "table_3"]);
    expect(requests).toHaveLength(2);
    expect(countsRefreshed).toBe(1);
    expect(lastToast()).toMatchObject({
      title: "Issue dismissed",
      description: DISMISSED_FOR_EVERYONE,
      action: { title: "Undo" },
    });

    await act(async () => {
      lastToast().action!.onClick();
    });

    expect(changes[1]).toEqual({
      isDismissed: false,
      issueIds: [lateTable(2).id],
    });
    expect(rows()).toContain("table_2");
    expect(countsRefreshed).toBe(2);
  });

  test("a refusal is told, and the issue stays", async () => {
    outcomes[lateTable(1).id!] = DataIssueOutcome.NotPermitted;
    await openIssues();
    await pressIn("table_1");

    expect(lastToast()).toMatchObject({
      type: "error",
      title: "You do not have permission to change this issue.",
    });
    expect(rows()).toEqual(["table_1", "table_2", "table_3"]);
    expect(
      within(row("table_1")).getByTestId(ATTENTION_CHANGE_TEST_ID),
    ).toBeEnabled();
    expect(countsRefreshed).toBe(0);
  });

  test.each([
    [DataIssueOutcome.Unchanged, "Already dismissed."],
    [DataIssueOutcome.Over, "No longer an issue."],
  ])(
    "one that is %s already is told so, and the list read again",
    async (outcome: DataIssueOutcome, words: string) => {
      outcomes[lateTable(1).id!] = outcome;
      await openIssues();
      open = open.slice(1);
      await pressIn("table_1");

      expect(lastToast()).toMatchObject({ type: "info", title: words });
      expect(rows()).toEqual(["table_2", "table_3"]);
    },
  );

  test("who may not dismiss is told why, on the row and in Bulk Actions", async () => {
    gate = { isAllowed: false, disabledReason: NOT_ALLOWED };
    await openIssues();

    const button: HTMLElement = within(row("table_1")).getByTestId(
      ATTENTION_CHANGE_TEST_ID,
    );

    expect(button).toBeDisabled();
    fireEvent.mouseEnter(button.parentElement!);
    expect(await screen.findByRole("tooltip")).toHaveTextContent(NOT_ALLOWED);

    fireEvent.click(screen.getByTestId(ISSUES_SELECT_PAGE_TEST_ID));
    fireEvent.click(screen.getByRole("button", { name: "Bulk Actions" }));
    expect(screen.getByRole("menuitem", { name: /Dismiss/ })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });

  test("nothing is offered while the reader's permissions are not known, nor by a server from before this", async () => {
    gate = { isAllowed: false };
    await openIssues();

    expect(rows()).toHaveLength(3);
    expect(screen.queryByTestId(ATTENTION_CHANGE_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(ATTENTION_SELECT_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(ISSUES_BULK_TEST_ID)).toBeNull();
    cleanup();

    gate = { isAllowed: true };
    open = open.map((item: DataAttentionItem): DataAttentionItem => {
      return { ...item, id: undefined, dismissal: undefined };
    });
    await openIssues();

    expect(rows()).toHaveLength(3);
    expect(screen.queryByTestId(ATTENTION_CHANGE_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(ATTENTION_SELECT_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(ISSUES_BULK_TEST_ID)).toBeNull();
  });
});

describe("the dismissed issues", () => {
  test("are a press away once there are some, each with who dismissed it and when, and Restore", async () => {
    await openIssues();
    // Nothing was dismissed: nothing leads to an empty list.
    expect(screen.queryByTestId(ISSUES_VIEW_TEST_ID)).toBeNull();

    await pressIn("table_1");
    expect(
      screen.getByTestId(`${ISSUES_VIEW_TEST_ID}-dismissed`),
    ).toHaveTextContent(/^Dismissed\s?1$/);

    await act(async () => {
      fireEvent.click(screen.getByTestId(`${ISSUES_VIEW_TEST_ID}-dismissed`));
    });

    expect(requests[requests.length - 1]).toEqual({
      isDismissed: true,
      skip: 0,
      limit: 25,
    });
    expect(
      new URLSearchParams(window.location.search).get(
        `${DATA_OBSERVABILITY_ISSUES_LIST_ID}-filter`,
      ),
    ).toBe(JSON.stringify({ isDismissed: true }));
    expect(rows()).toEqual(["table_1"]);
    expect(
      within(row("table_1")).getByTestId(ATTENTION_DISMISSED_BY_TEST_ID),
    ).toHaveTextContent(/^Dismissed by Ada .+ ago$/);
    expect(
      within(row("table_1")).getByTestId(ATTENTION_CHANGE_TEST_ID),
    ).toHaveTextContent("Restore");

    await pressIn("table_1");
    expect(changes[1]).toMatchObject({ isDismissed: false });
    expect(lastToast()).toMatchObject({ title: "Issue restored" });
    expect(
      await screen.findByTestId("data-observability-issues-empty-dismissed"),
    ).toHaveTextContent("No dismissed issues");

    // The way back stays, though nothing is dismissed any more.
    await act(async () => {
      fireEvent.click(
        screen.getByTestId(`${ISSUES_VIEW_TEST_ID}-needs-attention`),
      );
    });
    expect(rows()).toEqual(["table_2", "table_3", "table_1"]);
  });

  test("of someone whose account is gone, only when", async () => {
    dismissed = [
      {
        ...lateTable(9),
        dismissal: { at: new Date().toISOString(), by: null },
      },
    ];
    window.history.replaceState(
      {},
      "",
      getIssuesRoute({ isDismissed: true }).toString(),
    );
    await openIssues();

    expect(
      screen.getByTestId(ATTENTION_DISMISSED_BY_TEST_ID),
    ).toHaveTextContent(/^Dismissed .+ ago$/);
  });

  test("clearing the filters shows all of them, not what needs someone", async () => {
    dismissed = [lateTable(9)];
    window.history.replaceState(
      {},
      "",
      getIssuesRoute({
        isDismissed: true,
        kind: DataAttentionKind.CheckFailing,
      }).toString(),
    );
    await openIssues();

    expect(
      screen.getByText(
        "Try another kind, database or owner, or clear the filters to see everything that was dismissed.",
      ),
    ).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(screen.getByTestId(EMPTY_TABLE_CLEAR_FILTERS_TEST_ID));
    });
    expect(rows()).toEqual(["table_9"]);
  });
});

describe("many at once, from Bulk Actions", () => {
  test("the ticked ones are dismissed in one request, without a question, and each that was not says why", async () => {
    outcomes[lateTable(3).id!] = DataIssueOutcome.Over;
    await openIssues();

    const box: HTMLElement = within(row("table_1")).getByTestId(
      ATTENTION_SELECT_TEST_ID,
    );
    expect(box).toHaveAttribute("aria-label", "Select table_1: Table Late");
    fireEvent.click(box);
    fireEvent.click(
      within(row("table_3")).getByTestId(ATTENTION_SELECT_TEST_ID),
    );
    expect(row("table_1")).toHaveAttribute("data-selected", "true");
    expect(row("table_2")).not.toHaveAttribute("data-selected");
    expect(screen.getByTestId(BULK_ROW_COUNT_TEST_ID)).toHaveTextContent(
      "2 selected",
    );

    await choose("Dismiss");
    await waitFor(() => {
      expect(screen.getByRole("dialog")).toHaveTextContent("1 Issue dismissed");
    });
    expect(screen.getByRole("dialog")).toHaveTextContent("1 Issue not changed");
    expect(screen.getByRole("dialog")).toHaveTextContent("No longer an issue.");
    expect(changes).toEqual([
      { isDismissed: true, issueIds: [lateTable(1).id, lateTable(3).id] },
    ]);

    open = [lateTable(2)];
    await closeResult();
    expect(rows()).toEqual(["table_2"]);
    expect(screen.queryByTestId(BULK_ROW_COUNT_TEST_ID)).toBeNull();
    expect(countsRefreshed).toBeGreaterThan(0);
  });

  test("every one that matches: asked first, as most are out of sight, then in requests of as many as one takes", async () => {
    const all: number = MAX_DATA_OBSERVABILITY_ISSUES_PAGE + 30;
    open = Array.from({ length: all }, (_: unknown, index: number) => {
      return lateTable(index + 1);
    });
    window.history.replaceState(
      {},
      "",
      getIssuesRoute({ kind: DataAttentionKind.TableLate }).toString(),
    );
    await openIssues();
    expect(rows()).toHaveLength(25);

    fireEvent.click(screen.getByTestId(ISSUES_SELECT_PAGE_TEST_ID));
    expect(screen.getByTestId(BULK_ROW_SELECT_ALL_TEST_ID)).toHaveTextContent(
      "Select all 1,030 issues",
    );
    await act(async () => {
      fireEvent.click(screen.getByTestId(BULK_ROW_SELECT_ALL_TEST_ID));
    });
    // Read with the same filter.
    expect(requests.slice(1)).toEqual([
      {
        kinds: [DataAttentionKind.TableLate],
        skip: 0,
        limit: MAX_DATA_OBSERVABILITY_ISSUES_PAGE,
      },
      {
        kinds: [DataAttentionKind.TableLate],
        skip: MAX_DATA_OBSERVABILITY_ISSUES_PAGE,
        limit: MAX_DATA_OBSERVABILITY_ISSUES_PAGE,
      },
    ]);
    expect(screen.getByTestId(BULK_ROW_COUNT_TEST_ID)).toHaveTextContent(
      "All 1,030 selected",
    );

    await choose("Dismiss");
    const question: HTMLElement = screen.getByRole("dialog");
    expect(question).toHaveTextContent("Dismiss 1,030 Issues");
    expect(changes).toHaveLength(0);
    await act(async () => {
      fireEvent.click(
        within(question).getByRole("button", { name: "Dismiss" }),
      );
    });
    await waitFor(() => {
      expect(screen.getByRole("dialog")).toHaveTextContent(
        "1,030 Issues dismissed",
      );
    });
    expect(
      changes.map((change: { issueIds: Array<string> }): number => {
        return change.issueIds.length;
      }),
    ).toEqual([MAX_DATA_OBSERVABILITY_ISSUES_PAGE, 30]);

    await closeResult();
    expect(rows()).toEqual([]);
  });

  test("under Dismissed, they are restored", async () => {
    dismissed = [lateTable(8), lateTable(9)];
    window.history.replaceState(
      {},
      "",
      getIssuesRoute({ isDismissed: true }).toString(),
    );
    await openIssues();
    fireEvent.click(screen.getByTestId(ISSUES_SELECT_PAGE_TEST_ID));
    await choose("Restore");

    await waitFor(() => {
      expect(screen.getByRole("dialog")).toHaveTextContent("2 Issues restored");
    });
    expect(changes).toEqual([
      { isDismissed: false, issueIds: [lateTable(8).id, lateTable(9).id] },
    ]);
  });

  test("a request that fails says why of each, and nothing left the list", async () => {
    await openIssues();
    getJestSpyOn(DataObservabilityApi, "changeIssues").mockRejectedValue(
      new Error("The server is restarting.") as never,
    );
    fireEvent.click(screen.getByTestId(ISSUES_SELECT_PAGE_TEST_ID));
    await choose("Dismiss");

    await waitFor(() => {
      expect(screen.getByRole("dialog")).toHaveTextContent(
        "3 Issues not dismissed",
      );
    });
    expect(screen.getByRole("dialog")).toHaveTextContent(
      "The server is restarting.",
    );
    await closeResult();
    expect(rows()).toHaveLength(3);
  });

  test("the last page's rows, all dismissed: the page before it is shown", async () => {
    open = Array.from({ length: 27 }, (_: unknown, index: number) => {
      return lateTable(index + 1);
    });
    await openIssues();
    await act(async () => {
      fireEvent.click(screen.getByTestId("pagination-next-button"));
    });
    expect(rows()).toEqual(["table_26", "table_27"]);

    fireEvent.click(screen.getByTestId(ISSUES_SELECT_PAGE_TEST_ID));
    await choose("Dismiss");
    await waitFor(() => {
      expect(screen.getByRole("dialog")).toHaveTextContent(
        "2 Issues dismissed",
      );
    });
    await closeResult();
    await waitFor(() => {
      expect(rows()).toHaveLength(25);
    });
    expect(requests[requests.length - 1]).toEqual({ skip: 0, limit: 25 });
  });
});

describe("nothing left but what was dismissed", () => {
  const WELL: RegExp = /Every database was read/;

  test("the Issues page says how many were dismissed, not that all is well, and leads to them", async () => {
    open = [];
    dismissed = [lateTable(1), lateTable(2)];
    await openIssues();

    const empty: HTMLElement = screen.getByTestId(
      "data-observability-issues-empty-but-dismissed",
    );
    expect(empty).toHaveTextContent("Nothing else needs attention right now");
    expect(empty).toHaveTextContent(
      "2 issues were dismissed. Each stays hidden while the same problem goes on.",
    );
    expect(screen.queryByText(WELL)).toBeNull();

    await act(async () => {
      fireEvent.click(
        within(empty).getByRole("button", { name: "Show Dismissed" }),
      );
    });
    expect(rows()).toEqual(["table_1", "table_2"]);
  });

  test("so does the Overview, whose rows are dismissed one at a time", async () => {
    open = [lateTable(1)];
    await openPage(<DataObservabilityOverviewPage {...pageProps} />);

    const card: HTMLElement = screen.getByTestId(NEEDS_ATTENTION_TEST_ID);
    // Its few rows are not ticked: All Issues is where many are dismissed.
    expect(screen.queryByTestId(ATTENTION_SELECT_TEST_ID)).toBeNull();
    await pressIn("table_1");

    await waitFor(() => {
      expect(card).toHaveTextContent("Nothing else needs attention right now.");
    });
    expect(card).toHaveTextContent(
      "1 issue was dismissed. It stays hidden while the same problem goes on.",
    );
    expect(within(card).queryByText(WELL)).toBeNull();
    expect(
      within(card).getByRole("link", { name: "Show Dismissed" }),
    ).toHaveAttribute("href", getIssuesRoute({ isDismissed: true }).toString());
  });
});
