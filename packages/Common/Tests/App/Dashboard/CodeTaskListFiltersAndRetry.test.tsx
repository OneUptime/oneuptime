import {
  afterEach,
  beforeAll,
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
  waitFor,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React, { ReactElement } from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import CodeFixTaskType from "../../../Types/AI/CodeFixTaskType";
import {
  CodeTaskListCountsJSON,
  CodeTaskListFilter,
  CodeTaskListKind,
  CodeTaskOriginType,
  CodeTaskState,
  CodeTaskSummaryJSON,
} from "../../../Types/AI/CodeTask";
import { TransientAIFailureKind } from "../../../Types/AI/TransientAIFailure";
import PullRequestState from "../../../Types/CodeRepository/PullRequestState";
import { CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME } from "../../../UI/Utils/LineDirection";
import CodeTaskList, {
  CODE_TASK_LIST_POLL_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeTaskList";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import persianLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/fa.json";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { goTo, PROJECT_ID } from "./SideMenuHarness";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * A repository's tasks, and Code's list of every task: filters that say
 * how many tasks each shows (in progress, waiting for you, pull request
 * open, failed, done), a search by title or number, a failed task's
 * reason on its row with Try again, failed tasks picked and tried again
 * together, and a task AI tries again by itself saying which attempt it
 * is on and when the next starts. A row is still one link to the task.
 */

const listTasksMock: MockFunction = getJestMockFunction();
const retryManyMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeApi",
  () => {
    return {
      __esModule: true,
      CODE_TASK_API_PATH: "/code-task",
      default: {
        listTasks: (...args: Array<unknown>) => {
          return listTasksMock(...args);
        },
        retryMany: (...args: Array<unknown>) => {
          return retryManyMock(...args);
        },
      },
    };
  },
);

const REPOSITORY_ID: string = "6c7d8e9f-0a1b-4c2d-9e3f-4a5b6c7d8e9f";
const FAILED_TASK_ID: string = "7d8e9f0a-1b2c-4d3e-8f4a-5b6c7d8e9f0a";
const STOPPED_TASK_ID: string = "8e9f0a1b-2c3d-4e4f-9a5b-6c7d8e9f0a1b";
const DONE_TASK_ID: string = "9f0a1b2c-3d4e-4f5a-8b6c-7d8e9f0a1b2c";
const RETRYING_TASK_ID: string = "0a1b2c3d-4e5f-4a6b-9c7d-8e9f0a1b2c3d";

const translation: i18n = createInstance();

beforeAll(async () => {
  await translation.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: englishLocale },
      fa: { translation: persianLocale },
    },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  listTasksMock.mockReset();
  retryManyMock.mockReset();
  goTo(`/dashboard/${PROJECT_ID}/code/repositories/${REPOSITORY_ID}`);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
});

function task(data: Partial<CodeTaskSummaryJSON> = {}): CodeTaskSummaryJSON {
  return {
    id: DONE_TASK_ID,
    taskNumber: 12,
    title: "Retry charges when the gateway times out",
    recipe: CodeFixTaskType.CodeRequest,
    state: CodeTaskState.Done,
    isQueued: false,
    createdAt: "2026-10-19T10:00:00.000Z",
    lastActivityAt: "2026-10-19T10:10:00.000Z",
    startedAt: "2026-10-19T10:00:30.000Z",
    completedAt: "2026-10-19T10:09:30.000Z",
    origin: { type: CodeTaskOriginType.Request, label: "Ada Lovelace" },
    turnCount: 1,
    codeRepositoryId: REPOSITORY_ID,
    ...data,
  };
}

// The server says the reader may try these again (CodeTaskTryAgain).
const FAILED: CodeTaskSummaryJSON = task({
  id: FAILED_TASK_ID,
  taskNumber: 14,
  title: "Add a retry budget to the payment client",
  state: CodeTaskState.Failed,
  errorMessage: "The AI could not finish: LLM completion request failed",
  retry: { attempt: 3, maxAttempts: 3 },
  canTryAgain: true,
});

const STOPPED: CodeTaskSummaryJSON = task({
  id: STOPPED_TASK_ID,
  taskNumber: 13,
  title: "Log the card brand on declined charges",
  state: CodeTaskState.Stopped,
  canTryAgain: true,
});

const COUNTS: CodeTaskListCountsJSON = {
  [CodeTaskListFilter.All]: 9,
  [CodeTaskListFilter.InProgress]: 2,
  [CodeTaskListFilter.WaitingForYou]: 1,
  [CodeTaskListFilter.PullRequestOpen]: 3,
  [CodeTaskListFilter.Failed]: 2,
  [CodeTaskListFilter.Done]: 1,
};

function answer(
  tasks: Array<CodeTaskSummaryJSON>,
  counts: CodeTaskListCountsJSON | undefined = COUNTS,
): Record<string, unknown> {
  return {
    tasks,
    count: tasks.length,
    skip: 0,
    limit: 20,
    ...(counts ? { counts } : {}),
  };
}

function draw(element: ReactElement): void {
  render(<I18nextProvider i18n={translation}>{element}</I18nextProvider>);
}

function drawList(data: { canRetry?: boolean; kind?: CodeTaskListKind } = {}): {
  onCount: MockFunction;
} {
  const onCount: MockFunction = getJestMockFunction();

  draw(
    <CodeTaskList
      scope={{ repositoryId: REPOSITORY_ID }}
      showFilters={true}
      canRetry={data.canRetry ?? true}
      kind={data.kind}
      onCount={onCount as unknown as (count: number) => void}
      emptyState={<p data-testid="empty-state">No tasks yet</p>}
    />,
  );

  return { onCount };
}

function lastListCall(): Record<string, unknown> {
  const calls: Array<Array<unknown>> = listTasksMock.mock.calls as Array<
    Array<unknown>
  >;
  return calls[calls.length - 1]![0] as Record<string, unknown>;
}

function rowOf(title: string): HTMLElement {
  return screen.getAllByTestId("code-task-row").find((row: HTMLElement) => {
    return row.textContent?.includes(title);
  })!;
}

describe("a task list's filters and search", () => {
  test("each filter says how many tasks it shows, and the page counts every task", async () => {
    listTasksMock.mockResolvedValue(answer([task(), FAILED]) as never);

    const { onCount } = drawList();

    const toolbar: HTMLElement = await screen.findByTestId(
      "code-task-list-toolbar",
    );
    const pills: Array<string> = within(toolbar)
      .getAllByRole("button")
      .map((pill: HTMLElement): string => {
        return pill.textContent || "";
      });

    expect(pills).toEqual([
      "All9",
      "In progress2",
      "Waiting for you1",
      "Pull request open3",
      "Failed2",
      "Done1",
    ]);
    expect(screen.getByTestId("code-task-filter-all")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(lastListCall()).toEqual({
      scope: { repositoryId: REPOSITORY_ID },
      skip: 0,
      limit: 20,
      filter: CodeTaskListFilter.All,
      search: "",
      withCounts: true,
    });
    // The page's own count is every task, not those of a filter.
    expect(onCount).toHaveBeenLastCalledWith(9);
  });

  test("a filter reads only its tasks, and says it is the one picked", async () => {
    listTasksMock.mockResolvedValue(answer([task(), FAILED]) as never);

    const { onCount } = drawList();
    await screen.findByTestId("code-task-list-toolbar");

    listTasksMock.mockResolvedValue(answer([FAILED]) as never);
    fireEvent.click(screen.getByTestId("code-task-filter-failed"));

    await waitFor(() => {
      expect(screen.getAllByTestId("code-task-row")).toHaveLength(1);
    });
    expect(lastListCall()["filter"]).toBe(CodeTaskListFilter.Failed);
    expect(screen.getByTestId("code-task-filter-failed")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByTestId("code-task-filter-all")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(onCount).toHaveBeenLastCalledWith(9);
  });

  test("the search reads once typing stops, with the filter picked", async () => {
    listTasksMock.mockResolvedValue(answer([task(), FAILED]) as never);

    drawList();
    await screen.findByTestId("code-task-list-toolbar");
    fireEvent.click(screen.getByTestId("code-task-filter-done"));
    await waitFor(() => {
      expect(lastListCall()["filter"]).toBe(CodeTaskListFilter.Done);
    });
    const callsBefore: number = listTasksMock.mock.calls.length;

    fireEvent.change(screen.getByTestId("code-task-list-search"), {
      target: { value: "  gateway " },
    });
    fireEvent.change(screen.getByTestId("code-task-list-search"), {
      target: { value: "  gateway" },
    });
    // Nothing is read while the person types.
    expect(listTasksMock.mock.calls.length).toBe(callsBefore);

    await waitFor(() => {
      expect(lastListCall()["search"]).toBe("gateway");
    });
    expect(lastListCall()["filter"]).toBe(CodeTaskListFilter.Done);
    // Typing stopped once: one read for it.
    expect(listTasksMock.mock.calls.length).toBe(callsBefore + 1);
    expect(screen.getByTestId("code-task-list-search")).toHaveAttribute(
      "aria-label",
      "Search tasks",
    );
  });

  test("nothing matches: said so with Clear filters, which shows every task again - not the empty page", async () => {
    listTasksMock.mockResolvedValue(answer([task(), FAILED]) as never);

    drawList();
    await screen.findByTestId("code-task-list-toolbar");

    listTasksMock.mockResolvedValue(answer([]) as never);
    fireEvent.click(screen.getByTestId("code-task-filter-waitingForYou"));

    const noMatch: HTMLElement = await screen.findByTestId(
      "code-task-list-no-match",
    );
    await waitFor(() => {
      expect(noMatch).toHaveTextContent("No tasks match.");
    });
    expect(screen.queryByTestId("empty-state")).toBeNull();
    // The filters stay, so another can be picked.
    expect(screen.getByTestId("code-task-list-toolbar")).toBeInTheDocument();

    listTasksMock.mockResolvedValue(answer([task(), FAILED]) as never);
    fireEvent.click(screen.getByTestId("code-task-list-clear-filters"));

    await waitFor(() => {
      expect(screen.getAllByTestId("code-task-row")).toHaveLength(2);
    });
    expect(lastListCall()["filter"]).toBe(CodeTaskListFilter.All);
    expect(lastListCall()["search"]).toBe("");
  });

  test("a search that matches nothing leaves the page's count alone, so the page keeps its list and its search", async () => {
    listTasksMock.mockResolvedValue(answer([task(), FAILED]) as never);

    const { onCount } = drawList();
    await screen.findByTestId("code-task-list-toolbar");
    expect(onCount).toHaveBeenLastCalledWith(9);
    const countsBefore: number = onCount.mock.calls.length;

    // The server counts what the search matches: nothing, in every filter.
    listTasksMock.mockResolvedValue(
      answer([], {
        [CodeTaskListFilter.All]: 0,
        [CodeTaskListFilter.InProgress]: 0,
        [CodeTaskListFilter.WaitingForYou]: 0,
        [CodeTaskListFilter.PullRequestOpen]: 0,
        [CodeTaskListFilter.Failed]: 0,
        [CodeTaskListFilter.Done]: 0,
      }) as never,
    );
    fireEvent.change(screen.getByTestId("code-task-list-search"), {
      target: { value: "nothing like this" },
    });

    await waitFor(() => {
      expect(lastListCall()["search"]).toBe("nothing like this");
    });
    expect(await screen.findByText("No tasks match.")).toBeInTheDocument();
    /*
     * Told nothing: the Code page and a repository's page hide their list
     * when told there is no task at all, and the search went with it.
     */
    expect(onCount.mock.calls.length).toBe(countsBefore);
    expect(screen.getByTestId("code-task-list-search")).toHaveValue(
      "nothing like this",
    );

    // Emptied, the search counts every task again.
    listTasksMock.mockResolvedValue(answer([task(), FAILED]) as never);
    fireEvent.click(screen.getByTestId("code-task-list-search-clear"));
    await waitFor(() => {
      expect(screen.getAllByTestId("code-task-row")).toHaveLength(2);
    });
    expect(onCount).toHaveBeenLastCalledWith(9);
  });

  test("a filter read without counts tells the page nothing; with no filter, how many it shows", async () => {
    // An answer with no counts (an older server): only how many it shows.
    const uncounted: (
      tasks: Array<CodeTaskSummaryJSON>,
    ) => Record<string, unknown> = (
      tasks: Array<CodeTaskSummaryJSON>,
    ): Record<string, unknown> => {
      return { tasks, count: tasks.length, skip: 0, limit: 20 };
    };
    listTasksMock.mockResolvedValue(uncounted([task(), FAILED]) as never);

    const { onCount } = drawList();
    await screen.findAllByTestId("code-task-row");
    // No counts: every task, as the list reads them.
    expect(onCount).toHaveBeenLastCalledWith(2);

    listTasksMock.mockResolvedValue(uncounted([FAILED]) as never);
    fireEvent.click(screen.getByTestId("code-task-filter-failed"));
    await waitFor(() => {
      expect(screen.getAllByTestId("code-task-row")).toHaveLength(1);
    });
    // One failed task is not one task in all.
    expect(onCount).toHaveBeenLastCalledWith(2);
  });

  test("the search box has a magnifier and an x that empties it; Escape empties it too", async () => {
    listTasksMock.mockResolvedValue(answer([task(), FAILED]) as never);

    drawList();
    await screen.findByTestId("code-task-list-toolbar");

    const box: HTMLElement = screen.getByTestId("code-task-list-search-box");
    const input: HTMLElement = screen.getByTestId("code-task-list-search");
    // Nothing typed: nothing to empty.
    expect(screen.queryByTestId("code-task-list-search-clear")).toBeNull();
    // It takes the rest of the filters' line, never less than 12rem.
    expect(box).toHaveClass("flex-1", "min-w-[12rem]");

    fireEvent.change(input, { target: { value: "gateway" } });
    const clear: HTMLElement = screen.getByTestId(
      "code-task-list-search-clear",
    );
    expect(clear).toHaveAttribute("aria-label", "Clear Search");
    fireEvent.click(clear);
    expect(input).toHaveValue("");

    fireEvent.change(input, { target: { value: "gateway" } });
    fireEvent.keyDown(input, { key: "Escape" });
    expect(input).toHaveValue("");
  });

  test("no task at all: the empty page, not filters over nothing", async () => {
    listTasksMock.mockResolvedValue(
      answer([], {
        ...COUNTS,
        [CodeTaskListFilter.All]: 0,
      }) as never,
    );

    drawList();

    expect(await screen.findByTestId("empty-state")).toBeInTheDocument();
    expect(screen.queryByTestId("code-task-list-toolbar")).toBeNull();
  });

  test("a failed read says why, keeps the filters, and tries again", async () => {
    listTasksMock.mockRejectedValue(new Error("The list could not be read."));

    drawList();

    expect(
      await screen.findByText("The list could not be read."),
    ).toBeInTheDocument();
    expect(screen.getByTestId("code-task-list-toolbar")).toBeInTheDocument();

    listTasksMock.mockResolvedValue(answer([task()]) as never);
    fireEvent.click(screen.getByTestId("refresh-button"));

    expect(await screen.findByTestId("code-task-row")).toBeInTheDocument();
    expect(screen.queryByTestId("code-task-list-error")).toBeNull();
  });

  test("a list of production reviews has no filters, and asks for none", async () => {
    listTasksMock.mockResolvedValue(answer([task()], undefined) as never);

    drawList({ kind: CodeTaskListKind.ProductionReviews });

    await screen.findByTestId("code-task-row");
    expect(screen.queryByTestId("code-task-list-toolbar")).toBeNull();
    expect(lastListCall()).toEqual({
      scope: { repositoryId: REPOSITORY_ID },
      skip: 0,
      limit: 20,
      kind: CodeTaskListKind.ProductionReviews,
    });
  });
});

describe("a task list's rows", () => {
  test("a failed task says after how many attempts as its state, and why under its facts - and its row is still one link", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED]) as never);

    drawList();

    const row: HTMLElement = await screen.findByTestId("code-task-row");
    expect(within(row).getByTestId("code-task-row-state")).toHaveTextContent(
      /^Failed after 3 attempts$/,
    );
    // The reason as it was written, said once: not after the attempts again.
    expect(within(row).getByTestId("code-task-row-error")).toHaveTextContent(
      /^The AI could not finish: LLM completion request failed$/,
    );
    expect(within(row).getAllByRole("link")).toHaveLength(1);
    expect(within(row).getByRole("link")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/code/tasks/${FAILED_TASK_ID}`,
    );
  });

  test("a task AI tries again by itself says which attempt, and when the next starts, instead of Queued", async () => {
    listTasksMock.mockResolvedValue(
      answer([
        task({
          id: RETRYING_TASK_ID,
          state: CodeTaskState.Working,
          isQueued: true,
          completedAt: undefined,
          retry: {
            attempt: 2,
            maxAttempts: 3,
            nextAttemptAt: new Date(Date.now() + 4 * 60_000).toISOString(),
            kind: TransientAIFailureKind.ProviderUnavailable,
            reason: "503 Service Unavailable",
          },
        }),
      ]) as never,
    );

    drawList();

    const row: HTMLElement = await screen.findByTestId("code-task-row");
    const note: HTMLElement = within(row).getByTestId("code-task-row-retry");
    expect(note).toHaveTextContent("Attempt 2 of 3");
    expect(note).toHaveTextContent(/Trying again in (3|4) minutes/);
    // Why, for whoever points at it.
    expect(note).toHaveAttribute(
      "title",
      "The AI model provider did not answer.",
    );
    expect(within(row).queryByTestId("code-task-row-state")).toBeNull();
    // It is not failed: nothing to try again by hand.
    expect(within(row).queryByTestId("code-task-row-retry-button")).toBeNull();
    expect(within(row).queryByTestId("code-task-row-select")).toBeNull();
  });

  test("a row says how long AI worked, and whether its pull request merged or closed", async () => {
    listTasksMock.mockResolvedValue(
      answer([
        task({
          pullRequest: {
            number: 418,
            url: "https://github.com/acme/checkout-api/pull/418",
            state: PullRequestState.Merged,
          },
        }),
        task({
          id: STOPPED_TASK_ID,
          title: "Close the idle connections",
          pullRequest: {
            number: 419,
            url: "https://github.com/acme/checkout-api/pull/419",
            state: PullRequestState.Closed,
          },
        }),
      ]) as never,
    );

    drawList();

    await screen.findAllByTestId("code-task-row");
    const merged: HTMLElement = rowOf(
      "Retry charges when the gateway times out",
    );
    expect(
      within(merged).getByTestId("code-task-row-duration"),
    ).toHaveTextContent("worked 9 minutes");
    expect(
      within(merged).getByTestId("code-task-row-pull-request"),
    ).toHaveTextContent("PR #418Merged");
    expect(
      within(rowOf("Close the idle connections")).getByTestId(
        "code-task-row-pull-request-state",
      ),
    ).toHaveTextContent("Closed");
  });

  test("in Persian, its filters and its rows count in Persian digits", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED]) as never);
    await translation.changeLanguage("fa");

    try {
      drawList();

      const row: HTMLElement = await screen.findByTestId("code-task-row");
      const error: HTMLElement = within(row).getByTestId("code-task-row-error");
      expect(within(row).getByTestId("code-task-row-state")).toHaveTextContent(
        "ناموفق پس از ۳ تلاش",
      );
      // The error and the title as they were written: their stops at their ends.
      expect(
        within(error).getByText(
          "The AI could not finish: LLM completion request failed",
        ).tagName,
      ).toBe("BDI");
      expect(
        within(error).getByText(
          "The AI could not finish: LLM completion request failed",
        ),
      ).toHaveAttribute("dir", "ltr");
      expect(
        within(row).getByText("Add a retry budget to the payment client"),
      ).toHaveAttribute("dir", "ltr");
      expect(
        within(screen.getByTestId("code-task-filter-failed")).getByTestId(
          "code-task-filter-count",
        ),
      ).toHaveTextContent("۲");
    } finally {
      await translation.changeLanguage("en");
    }
  });

  test("on a Persian page, an English title and reason cut short end in ... at their own end, and a short one starts where the page's lines do", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED]) as never);
    await translation.changeLanguage("fa");

    try {
      drawList();

      const row: HTMLElement = await screen.findByTestId("code-task-row");
      /*
       * The boxes that cut them read as they do, as wide as their words up
       * to the row's: never aligned to their end, which loses Chrome's "..."
       * of a clamped line.
       */
      for (const testId of ["code-task-row-title", "code-task-row-error"]) {
        const box: HTMLElement = within(row).getByTestId(testId);
        expect(box).toHaveAttribute("dir", "ltr");
        expect(box).toHaveClass(
          "line-clamp-2",
          ...CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME.split(" "),
        );
        expect(box).not.toHaveClass("text-end");
      }
    } finally {
      await translation.changeLanguage("en");
    }

    cleanup();
    listTasksMock.mockResolvedValue(answer([FAILED]) as never);
    drawList();

    // On an English page they read as the page does: no direction of their own.
    const row: HTMLElement = await screen.findByTestId("code-task-row");
    for (const testId of ["code-task-row-title", "code-task-row-error"]) {
      const box: HTMLElement = within(row).getByTestId(testId);
      expect(box).not.toHaveAttribute("dir");
      expect(box).not.toHaveClass(
        ...CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME.split(" "),
      );
    }
  });
});

describe("trying failed tasks again from the list", () => {
  test("a failed or stopped row has Try again, which asks it again and reads the list again", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED, STOPPED, task()]) as never);
    retryManyMock.mockResolvedValue({ retried: 1, failed: [] } as never);

    drawList();
    await screen.findAllByTestId("code-task-row");

    // Only the failed and the stopped one.
    expect(screen.getAllByTestId("code-task-row-retry-button")).toHaveLength(2);
    expect(screen.getAllByTestId("code-task-row-select")).toHaveLength(2);
    expect(
      within(rowOf("Retry charges when the gateway times out")).queryByTestId(
        "code-task-row-retry-button",
      ),
    ).toBeNull();

    const callsBefore: number = listTasksMock.mock.calls.length;
    fireEvent.click(
      within(rowOf("Add a retry budget to the payment client")).getByTestId(
        "code-task-row-retry-button",
      ),
    );

    expect(
      await screen.findByTestId("code-task-list-retry-result"),
    ).toHaveTextContent("Trying 1 task again.");
    expect(retryManyMock).toHaveBeenCalledWith([FAILED_TASK_ID]);
    await waitFor(() => {
      expect(listTasksMock.mock.calls.length).toBe(callsBefore + 1);
    });
  });

  test("failed tasks picked are tried again together; one that cannot be says why", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED, STOPPED, task()]) as never);
    retryManyMock.mockResolvedValue({
      retried: 1,
      failed: [
        {
          taskId: STOPPED_TASK_ID,
          message: "This repository's Runner takes no AI code fixes.",
        },
      ],
    } as never);

    drawList();
    await screen.findAllByTestId("code-task-row");

    fireEvent.click(
      within(rowOf("Add a retry budget to the payment client")).getByRole(
        "checkbox",
        { name: "Select Add a retry budget to the payment client" },
      ),
    );

    const bulk: HTMLElement = screen.getByTestId("code-task-list-bulk");
    expect(bulk).toHaveTextContent("1 selected");
    fireEvent.click(within(bulk).getByTestId("code-task-list-select-all"));
    expect(bulk).toHaveTextContent("2 selected");
    // Every one that can be is picked: nothing more to select.
    expect(within(bulk).queryByTestId("code-task-list-select-all")).toBeNull();

    fireEvent.click(within(bulk).getByTestId("code-task-list-retry-selected"));

    const result: HTMLElement = await screen.findByTestId(
      "code-task-list-retry-result",
    );
    expect(retryManyMock).toHaveBeenCalledWith([
      FAILED_TASK_ID,
      STOPPED_TASK_ID,
    ]);
    expect(result).toHaveTextContent(
      "Trying 1 task again. 1 task could not be tried again: This repository's Runner takes no AI code fixes.",
    );
    // Nothing stays picked.
    expect(
      screen
        .getAllByTestId("code-task-row-select")
        .filter((box: HTMLElement): boolean => {
          return (box as HTMLInputElement).checked;
        }),
    ).toHaveLength(0);
  });

  test("Clear unpicks every task", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED, STOPPED]) as never);

    drawList();
    await screen.findAllByTestId("code-task-row");

    fireEvent.click(screen.getAllByTestId("code-task-row-select")[0]!);
    fireEvent.click(
      within(screen.getByTestId("code-task-list-bulk")).getByRole("button", {
        name: "Clear",
      }),
    );

    expect(screen.queryByTestId("code-task-list-bulk")).toBeNull();
  });

  test("a failed request to try again says why", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED]) as never);
    retryManyMock.mockRejectedValue(new Error("You are offline."));

    drawList();
    await screen.findByTestId("code-task-row");
    fireEvent.click(screen.getByTestId("code-task-row-retry-button"));

    expect(
      await screen.findByTestId("code-task-list-retry-result"),
    ).toHaveTextContent("1 task could not be tried again: You are offline.");
  });

  test("a reader who may not ask AI here has neither Try again nor a box to pick", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED, STOPPED]) as never);

    drawList({ canRetry: false });
    await screen.findAllByTestId("code-task-row");

    expect(screen.queryByTestId("code-task-row-retry-button")).toBeNull();
    expect(screen.queryByTestId("code-task-row-select")).toBeNull();
    // No box anywhere: no row keeps a place for one.
    expect(screen.queryByTestId("code-task-row-select-space")).toBeNull();
    // The reason is still said.
    expect(screen.getByTestId("code-task-row-error")).toBeInTheDocument();
    // A stopped task with nothing to do about it is not said in words.
    expect(
      within(rowOf("Log the card brand on declined charges")).queryByTestId(
        "code-task-row-state",
      ),
    ).toBeNull();
  });

  test("a stopped row that offers Try again says it stopped, so the button has its reason", async () => {
    listTasksMock.mockResolvedValue(answer([STOPPED]) as never);

    drawList();

    const row: HTMLElement = await screen.findByTestId("code-task-row");
    expect(within(row).getByTestId("code-task-row-state")).toHaveTextContent(
      /^Stopped$/,
    );
    expect(
      within(row).getByTestId("code-task-row-retry-button"),
    ).toBeInTheDocument();
  });

  test("a row with no box keeps the box's place, so every row's mark and title start in one column", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED, task()]) as never);

    drawList();
    await screen.findAllByTestId("code-task-row");

    const done: HTMLElement = rowOf("Retry charges when the gateway times out");
    const failed: HTMLElement = rowOf(
      "Add a retry budget to the payment client",
    );
    expect(within(done).queryByTestId("code-task-row-select")).toBeNull();
    const space: HTMLElement = within(done).getByTestId(
      "code-task-row-select-space",
    );
    expect(space).toHaveAttribute("aria-hidden", "true");

    // The place is the box's own size and margin, and both links start alike.
    const box: HTMLElement = within(failed).getByTestId("code-task-row-select");
    for (const name of ["ml-4", "h-4", "w-4", "sm:ml-5"]) {
      expect(box).toHaveClass(name);
      expect(space).toHaveClass(name);
    }
    expect(within(done).getByRole("link")).toHaveClass("pl-3");
    expect(within(failed).getByRole("link")).toHaveClass("pl-3");
    expect(within(done).getByRole("link")).not.toHaveClass("pl-4");
  });

  test("on a phone, a row's Try again goes under its words, where its title starts", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED]) as never);

    drawList();

    const row: HTMLElement = await screen.findByTestId("code-task-row");
    // The row wraps only on a phone.
    expect(row).toHaveClass("flex-wrap", "sm:flex-nowrap");
    const tryAgain: HTMLElement = within(row).getByTestId(
      "code-task-row-try-again",
    );
    /*
     * A line of its own, starting where the title does: the box's column
     * (1rem + 1rem), the link's start (0.75rem), the mark (1.25rem) and the
     * gap after it (0.75rem). Beside the words from sm up.
     */
    expect(tryAgain).toHaveClass(
      "max-sm:basis-full",
      "max-sm:pl-[4.75rem]",
      "sm:mt-2.5",
      "sm:mr-5",
    );
    expect(
      within(tryAgain).getByTestId("code-task-row-retry-button"),
    ).toHaveTextContent("Try again");
  });

  test("the bar's live region is its words: the count, then what trying again did - not its buttons", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED, STOPPED]) as never);
    retryManyMock.mockResolvedValue({ retried: 2, failed: [] } as never);

    drawList();
    await screen.findAllByTestId("code-task-row");

    fireEvent.click(screen.getAllByTestId("code-task-row-select")[0]!);
    const bulk: HTMLElement = screen.getByTestId("code-task-list-bulk");
    expect(bulk).not.toHaveAttribute("role");
    const status: HTMLElement = within(bulk).getByRole("status");
    expect(status).toHaveTextContent(/^1 selected$/);
    expect(
      within(status).queryByTestId("code-task-list-retry-selected"),
    ).toBeNull();

    fireEvent.click(within(bulk).getByTestId("code-task-list-select-all"));
    fireEvent.click(within(bulk).getByTestId("code-task-list-retry-selected"));

    // The same region says the result: a screen reader hears it change.
    await waitFor(() => {
      expect(status).toHaveTextContent(/^Trying 2 tasks again\.$/);
    });
    expect(screen.getByTestId("code-task-list-bulk")).toContainElement(status);
  });

  /*
   * A fix OneUptime started is tried again from the list too (#6509), when
   * the server says it may be: one with a pull request it would open a
   * second of, or one in a repository the reader may only read, is not.
   */
  test("a fix OneUptime started is tried again from the list as a request is, where the server says it may be", async () => {
    const EXCEPTION_FIX_ID: string = "1b2c3d4e-5f6a-4b7c-8d9e-0f1a2b3c4d5e";

    listTasksMock.mockResolvedValue(
      answer([
        {
          ...FAILED,
          id: EXCEPTION_FIX_ID,
          title: "Fix TypeError in checkout",
          recipe: CodeFixTaskType.FixException,
          origin: { type: CodeTaskOriginType.Exception, label: "TypeError" },
        },
        {
          ...STOPPED,
          title: "Fix the slow trace",
          recipe: CodeFixTaskType.FixPerformance,
          origin: { type: CodeTaskOriginType.Trace, label: "GET /cart" },
          canTryAgain: undefined,
          pullRequest: { number: 7, state: PullRequestState.Open },
        },
      ]) as never,
    );
    retryManyMock.mockResolvedValue({ retried: 1, failed: [] } as never);

    drawList();
    await screen.findAllByTestId("code-task-row");

    expect(screen.getAllByTestId("code-task-row-retry-button")).toHaveLength(1);
    expect(
      within(rowOf("Fix the slow trace")).queryByTestId(
        "code-task-row-retry-button",
      ),
    ).toBeNull();

    fireEvent.click(
      within(rowOf("Fix TypeError in checkout")).getByTestId(
        "code-task-row-retry-button",
      ),
    );

    expect(
      await screen.findByTestId("code-task-list-retry-result"),
    ).toHaveTextContent("Trying 1 task again.");
    expect(retryManyMock).toHaveBeenCalledWith([EXCEPTION_FIX_ID]);
  });

  test("negative control: a failed row the server does not mark offers neither Try again nor a box", async () => {
    listTasksMock.mockResolvedValue(
      answer([{ ...FAILED, canTryAgain: undefined }]) as never,
    );

    drawList();
    await screen.findByTestId("code-task-row");

    expect(screen.queryByTestId("code-task-row-retry-button")).toBeNull();
    expect(screen.queryByTestId("code-task-row-select")).toBeNull();
    expect(screen.getByTestId("code-task-row-error")).toHaveTextContent(
      "LLM completion request failed",
    );
  });

  /*
   * Picked across repositories, tasks can be refused for different
   * reasons (#6508): each refused row says its own, and the bar how many.
   */
  test("tasks refused for different reasons each say why on their own row", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED, STOPPED]) as never);
    retryManyMock.mockResolvedValue({
      retried: 0,
      failed: [
        {
          taskId: FAILED_TASK_ID,
          message: "This repository's Runner takes no AI code fixes.",
        },
        {
          taskId: STOPPED_TASK_ID,
          message:
            "You can read this repository's tasks. Asking AI to work in it takes permission to edit the repository - ask a Project Admin for it.",
        },
      ],
    } as never);

    drawList();
    await screen.findAllByTestId("code-task-row");

    fireEvent.click(screen.getAllByTestId("code-task-row-select")[0]!);
    fireEvent.click(
      within(screen.getByTestId("code-task-list-bulk")).getByTestId(
        "code-task-list-select-all",
      ),
    );
    fireEvent.click(screen.getByTestId("code-task-list-retry-selected"));

    expect(
      await screen.findByTestId("code-task-list-retry-result"),
    ).toHaveTextContent(
      "2 tasks could not be tried again: each says why below.",
    );
    expect(
      within(rowOf("Add a retry budget to the payment client")).getByTestId(
        "code-task-row-not-tried-again",
      ),
    ).toHaveTextContent(
      "Not tried again: This repository's Runner takes no AI code fixes.",
    );
    expect(
      within(rowOf("Log the card brand on declined charges")).getByTestId(
        "code-task-row-not-tried-again",
      ),
    ).toHaveTextContent(
      "Not tried again: You can read this repository's tasks.",
    );
  });

  test("tasks refused for one reason say it once, in the bar, not on each row", async () => {
    listTasksMock.mockResolvedValue(answer([FAILED, STOPPED]) as never);
    retryManyMock.mockResolvedValue({
      retried: 0,
      failed: [FAILED_TASK_ID, STOPPED_TASK_ID].map((taskId: string) => {
        return {
          taskId,
          message:
            "OneUptime AI is switched off for this project. A Project Owner can turn it on.",
        };
      }),
    } as never);

    drawList();
    await screen.findAllByTestId("code-task-row");

    fireEvent.click(screen.getAllByTestId("code-task-row-select")[0]!);
    fireEvent.click(screen.getByTestId("code-task-list-select-all"));
    fireEvent.click(screen.getByTestId("code-task-list-retry-selected"));

    expect(
      await screen.findByTestId("code-task-list-retry-result"),
    ).toHaveTextContent(
      "2 tasks could not be tried again: OneUptime AI is switched off for this project.",
    );
    expect(screen.queryByTestId("code-task-row-not-tried-again")).toBeNull();
  });
});

/*
 * CODE'S OWN PAGE (#6508): its list across every repository offers Try
 * again, and a box for Retry selected, on the rows the server marks - per
 * repository - with no page-wide switch to pass.
 */
describe("trying tasks again on Code's own page, across repositories", () => {
  const OTHER_REPOSITORY_ID: string = "5b6c7d8e-9f0a-4b1c-8d2e-3f4a5b6c7d8e";

  function drawEveryTask(): void {
    draw(
      <CodeTaskList
        scope={{ allRepositories: true }}
        showFilters={true}
        repositoryNames={
          new Map<string, string>([
            [REPOSITORY_ID, "payments-api"],
            [OTHER_REPOSITORY_ID, "checkout-web"],
          ])
        }
        emptyState={<p data-testid="empty-state">No tasks yet</p>}
      />,
    );
  }

  test("a row of a repository the reader may ask in has Try again and a box; one of a repository they may only read has neither, and keeps its reason", async () => {
    listTasksMock.mockResolvedValue(
      answer([
        FAILED,
        {
          ...STOPPED,
          codeRepositoryId: OTHER_REPOSITORY_ID,
          canTryAgain: undefined,
          errorMessage: "Stopped by Grace Hopper.",
        },
      ]) as never,
    );
    retryManyMock.mockResolvedValue({ retried: 1, failed: [] } as never);

    drawEveryTask();
    await screen.findAllByTestId("code-task-row");

    const here: HTMLElement = rowOf("Add a retry budget to the payment client");
    const there: HTMLElement = rowOf("Log the card brand on declined charges");

    expect(within(here).getByTestId("code-task-row-retry-button")).toBeTruthy();
    expect(within(here).getByTestId("code-task-row-select")).toBeTruthy();
    expect(
      within(here).getByTestId("code-task-row-repository"),
    ).toHaveTextContent("payments-api");
    expect(
      within(there).queryByTestId("code-task-row-retry-button"),
    ).toBeNull();
    expect(within(there).queryByTestId("code-task-row-select")).toBeNull();
    // Its place is kept, so every row's title starts in one column.
    expect(
      within(there).getByTestId("code-task-row-select-space"),
    ).toBeTruthy();

    fireEvent.click(within(here).getByTestId("code-task-row-select"));
    fireEvent.click(screen.getByTestId("code-task-list-retry-selected"));

    expect(
      await screen.findByTestId("code-task-list-retry-result"),
    ).toHaveTextContent("Trying 1 task again.");
    expect(retryManyMock).toHaveBeenCalledWith([FAILED_TASK_ID]);
  });

  test("Select all picks only the rows that may be tried again, across repositories", async () => {
    listTasksMock.mockResolvedValue(
      answer([
        FAILED,
        { ...STOPPED, codeRepositoryId: OTHER_REPOSITORY_ID },
        task(),
      ]) as never,
    );

    drawEveryTask();
    await screen.findAllByTestId("code-task-row");

    fireEvent.click(screen.getAllByTestId("code-task-row-select")[0]!);
    fireEvent.click(screen.getByTestId("code-task-list-select-all"));

    expect(screen.getByTestId("code-task-list-bulk")).toHaveTextContent(
      "2 selected",
    );
  });
});

/*
 * #12692: WHILE A TASK IS IN PROGRESS THE LIST READS ITSELF AGAIN, EVERY 8
 * SECONDS, ONLY WHILE ITS TAB IS SHOWN. It ran on a setInterval of its own,
 * on and on in a tab left hidden for as long as a task worked. It runs on
 * useVisibilityAwareInterval now: nothing while the tab is hidden, once when
 * it is shown again, and nothing more while a read outlasts the 8 seconds.
 */
describe("a list with a task in progress", () => {
  const MINUTE: number = 60_000;
  const WORKING: CodeTaskSummaryJSON = task({
    state: CodeTaskState.Working,
    completedAt: undefined,
  });

  beforeEach(() => {
    jest.useFakeTimers();
    // Each read comes exactly on its interval: no spread either way.
    tickOnTheInterval();
    listTasksMock.mockResolvedValue(answer([WORKING]) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    resetTabVisibility();
  });

  function reads(): number {
    return listTasksMock.mock.calls.length;
  }

  async function drawWorkingList(): Promise<void> {
    await act(async () => {
      drawList();
    });
    await advance(0);
    expect(screen.getAllByTestId("code-task-row")).toHaveLength(1);
  }

  test("reads itself again every 8 seconds, and no more once no task is in progress", async () => {
    await drawWorkingList();
    expect(reads()).toBe(1);

    await advance(CODE_TASK_LIST_POLL_MS - 1_000);
    expect(reads()).toBe(1);
    await advance(1_000);
    expect(reads()).toBe(2);

    // The task is done: the next read says so, and the reads stop.
    listTasksMock.mockResolvedValue(answer([task()]) as never);
    await advance(CODE_TASK_LIST_POLL_MS);
    expect(reads()).toBe(3);

    await advance(10 * MINUTE);
    expect(reads()).toBe(3);
  });

  test("hidden for an hour it reads nothing; shown again, once at once, and again 8 seconds later", async () => {
    await drawWorkingList();
    expect(reads()).toBe(1);

    await setTabVisibility("hidden");
    await advance(60 * MINUTE);
    expect(reads()).toBe(1);

    await setTabVisibility("visible");
    expect(reads()).toBe(2);
    // As many tasks as it shows, with the filter and search it shows them by.
    expect(lastListCall()).toEqual({
      scope: { repositoryId: REPOSITORY_ID },
      skip: 0,
      limit: 20,
      filter: CodeTaskListFilter.All,
      search: "",
      withCounts: true,
    });

    await advance(CODE_TASK_LIST_POLL_MS - 1_000);
    expect(reads()).toBe(2);
    await advance(1_000);
    expect(reads()).toBe(3);
  });

  test("a read that outlasts the 8 seconds is left to land: no read starts on top of it", async () => {
    await drawWorkingList();
    expect(reads()).toBe(1);

    // From now on a read answers only when the test says.
    const answers: Array<() => void> = [];
    listTasksMock.mockImplementation(() => {
      return new Promise((resolve: (value: unknown) => void) => {
        answers.push((): void => {
          resolve(answer([WORKING]));
        });
      });
    });

    await advance(CODE_TASK_LIST_POLL_MS);
    expect(reads()).toBe(2);

    // A minute goes by while it runs: not a read among them.
    await advance(MINUTE);
    expect(reads()).toBe(2);

    await act(async () => {
      answers.shift()!();
    });
    await advance(0);
    expect(screen.getAllByTestId("code-task-row")).toHaveLength(1);

    // The next 8 seconds read once more, not the seven it skipped.
    await advance(CODE_TASK_LIST_POLL_MS);
    expect(reads()).toBe(3);
  });
});
