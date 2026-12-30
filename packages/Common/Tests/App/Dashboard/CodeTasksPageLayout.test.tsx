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
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import CodeFixTaskType from "../../../Types/AI/CodeFixTaskType";
import {
  CodeTaskListCountsJSON,
  CodeTaskListFilter,
  CodeTaskOriginType,
  CodeTaskState,
  CodeTaskSummaryJSON,
  CodeTaskTurnJSON,
} from "../../../Types/AI/CodeTask";
import CodeRepositoryType from "../../../Types/CodeRepository/CodeRepositoryType";
import PullRequestState from "../../../Types/CodeRepository/PullRequestState";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import { PANEL_BESIDE_PAGE_FROM_XL_CLASS_NAME } from "../../../UI/Utils/PageTop";
import { CODE_COLUMN_CLASS_NAME } from "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeAskBox";
import CodeTaskList from "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeTaskList";
import { CODE_TASK_DETAILS_CLASS_NAME } from "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeTaskDetails";
import CodePage from "../../../../App/FeatureSet/Dashboard/src/Pages/Code/Code";
import CodeRepositoryTasks, {
  CODE_TASKS_WIDE_CLASS_NAME,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Code/Repository/Tasks";
import CodeRepositoryProductionReviews from "../../../../App/FeatureSet/Dashboard/src/Pages/Code/Repository/ProductionReviews";
import CodeTaskConversation, {
  CODE_TASK_HEADER_FACTS_CLASS_NAME,
  CODE_TASK_PAGE_CLASS_NAME,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Code/Task/Conversation";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { goTo, PROJECT_ID } from "./SideMenuHarness";

/*
 * Regression and layout suite for issue #13034 (Code > Tasks, Task detail,
 * Repository > Tasks, and Repository > Production Reviews).
 *
 * Ensures every Code workspace page takes the full available content width
 * flush with the navigation bar, side menu, and breadcrumbs (never trapped in
 * a narrow centred max-w-3xl / max-w-5xl island with empty space on either
 * side), while keeping accessible landmarks, clear visual hierarchy, semantic
 * filter states, error callouts, and responsive behaviour intact.
 */

const getRepositoriesMock: MockFunction = getJestMockFunction();
const getRepositoriesByIdMock: MockFunction = getJestMockFunction();
const getRepositoryMock: MockFunction = getJestMockFunction();
const getBranchesMock: MockFunction = getJestMockFunction();
const listTasksMock: MockFunction = getJestMockFunction();
const getTaskMock: MockFunction = getJestMockFunction();
const retryManyMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeApi",
  () => {
    return {
      __esModule: true,
      CODE_TASK_API_PATH: "/code-task",
      NO_CODE_REPOSITORY_FACTS: {
        total: 0,
        connected: 0,
        notConnected: 0,
        isAnyOnGitHub: false,
        areAllOnGitHub: true,
        isAnyNotConnectedOnGitHub: false,
        areAllNotConnectedOnGitHub: true,
      },
      default: {
        getRepositories: (...args: Array<unknown>) => {
          return getRepositoriesMock(...args);
        },
        getRepositoriesById: (...args: Array<unknown>) => {
          return getRepositoriesByIdMock(...args);
        },
        getRepository: (...args: Array<unknown>) => {
          return getRepositoryMock(...args);
        },
        getBranches: (...args: Array<unknown>) => {
          return getBranchesMock(...args);
        },
        listTasks: (...args: Array<unknown>) => {
          return listTasksMock(...args);
        },
        getTask: (...args: Array<unknown>) => {
          return getTaskMock(...args);
        },
        retryMany: (...args: Array<unknown>) => {
          return retryManyMock(...args);
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Code/UseCodeTaskLive",
  () => {
    return {
      __esModule: true,
      default: (): void => {},
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AI/AIPlanGate",
  () => {
    return {
      __esModule: true,
      isAIAccessibleOnCurrentPlan: (): boolean => {
        return true;
      },
      default: (): ReactElement => {
        return <></>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Code/GitHubConnect",
  () => {
    return {
      __esModule: true,
      useGitHubConnect: () => {
        return {
          isGitHubAppConfigured: true,
          connectLock: { isLocked: false },
          connect: (): void => {},
          connectExisting: (): void => {},
          notices: <></>,
        };
      },
      ConnectGitHubEmptyState: (): ReactElement => {
        return <div data-testid="code-connect-github" />;
      },
      GitHubMark: (props: { className?: string }): ReactElement => {
        return <span className={props.className} />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeConnectDialog",
  () => {
    return {
      __esModule: true,
      useCodeConnectDialog: () => {
        return {
          open: (): void => {},
          notice: <></>,
          dialog: <></>,
        };
      },
    };
  },
);

const REPOSITORY_ID: string = "6c7d8e9f-0a1b-4c2d-9e3f-4a5b6c7d8e9f";
const TASK_ID: string = "7d8e9f0a-1b2c-4d3e-8f4a-5b6c7d8e9f0a";
const SECOND_TASK_ID: string = "8e9f0a1b-2c3d-4e4f-9a5b-6c7d8e9f0a1b";

const PAGE_PROPS: {
  pageRoute: Route;
  currentProject: null;
  hasPaymentMethod: boolean;
  hasAttemptedProjectFetch: boolean;
} = {
  pageRoute: new Route(`/dashboard/${PROJECT_ID}/code`),
  currentProject: null,
  hasPaymentMethod: true,
  hasAttemptedProjectFetch: true,
};

const translation: i18n = createInstance();

beforeAll(async () => {
  Element.prototype.scrollIntoView = (): void => {};
  await translation.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: englishLocale },
    },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  getRepositoriesMock.mockReset();
  getRepositoriesByIdMock.mockReset();
  getRepositoryMock.mockReset();
  getBranchesMock.mockReset();
  listTasksMock.mockReset();
  getTaskMock.mockReset();
  retryManyMock.mockReset();

  getRepositoriesByIdMock.mockResolvedValue([] as never);
  getBranchesMock.mockResolvedValue({
    branches: ["main"],
    defaultBranch: "main",
    hasMore: false,
  } as never);
  goTo(`/dashboard/${PROJECT_ID}/code`);
});

afterEach(() => {
  cleanup();
});

function draw(element: ReactElement): void {
  render(<I18nextProvider i18n={translation}>{element}</I18nextProvider>);
}

function makeRepository(overrides: Record<string, unknown> = {}): {
  repository: Record<string, unknown>;
  stats: { taskCount: number };
  canAsk: boolean;
  blocker: null;
} {
  return {
    repository: {
      id: REPOSITORY_ID,
      name: "oneuptime",
      organizationName: "OneUptime",
      repositoryName: "oneuptime",
      mainBranchName: "master",
      repositoryUrl: "https://github.com/OneUptime/oneuptime",
      provider: CodeRepositoryType.GitHub,
      isConnected: true,
      isProductionReviewEnabled: true,
      description: "Open-source observability platform.",
      ...overrides,
    },
    stats: { taskCount: 2 },
    canAsk: true,
    blocker: null,
  };
}

function makeTaskSummary(
  overrides: Partial<CodeTaskSummaryJSON> = {},
): CodeTaskSummaryJSON {
  return {
    id: TASK_ID,
    taskNumber: 293,
    title:
      "ValueTakenException: A Host with these values already exists. Please use different values and try again.",
    recipe: CodeFixTaskType.FixException,
    state: CodeTaskState.Failed,
    isQueued: false,
    createdAt: "2026-10-19T10:00:00.000Z",
    lastActivityAt: "2026-10-19T10:10:00.000Z",
    startedAt: "2026-10-19T10:00:00.000Z",
    completedAt: "2026-10-19T10:10:00.000Z",
    origin: {
      type: CodeTaskOriginType.Exception,
      label:
        "ValueTakenException: A Host with these values already exists. Please use different values and try again.",
      recordId: new ObjectID(REPOSITORY_ID).toString(),
    },
    errorMessage:
      "No fixes could be applied to any repository. Errors: OneUptime/oneuptime: Git did not finish in time and was stopped.",
    canTryAgain: true,
    turnCount: 1,
    codeRepositoryId: REPOSITORY_ID,
    repository: {
      name: "oneuptime",
      provider: CodeRepositoryType.GitHub,
    },
    ...overrides,
  };
}

const DEFAULT_COUNTS: CodeTaskListCountsJSON = {
  [CodeTaskListFilter.All]: 307,
  [CodeTaskListFilter.InProgress]: 0,
  [CodeTaskListFilter.WaitingForYou]: 0,
  [CodeTaskListFilter.PullRequestOpen]: 0,
  [CodeTaskListFilter.Failed]: 184,
  [CodeTaskListFilter.Done]: 123,
};

function makeTurn(overrides: Partial<CodeTaskTurnJSON> = {}): CodeTaskTurnJSON {
  return {
    runId: "11111111-1111-4111-8111-111111111111",
    recipe: CodeFixTaskType.FixException,
    status: AIRunStatus.Error,
    state: CodeTaskState.Failed,
    createdAt: "2026-10-19T10:00:00.000Z",
    startedAt: "2026-10-19T10:00:00.000Z",
    completedAt: "2026-10-19T10:10:00.000Z",
    steps: [],
    pullRequests: [],
    errorMessage:
      "No fixes could be applied to any repository. Git did not finish in time.",
    needsInput: false,
    ...overrides,
  };
}

describe("Code layout constants fill the full page width", () => {
  test("CODE_COLUMN_CLASS_NAME and CODE_TASKS_WIDE_CLASS_NAME never trap content in a centred narrow column", () => {
    for (const className of [
      CODE_COLUMN_CLASS_NAME,
      CODE_TASKS_WIDE_CLASS_NAME,
    ]) {
      const tokens: Array<string> = className.split(/\s+/);
      expect(tokens).toContain("w-full");
      expect(tokens).not.toContain("mx-auto");
      expect(tokens).not.toContain("max-w-2xl");
      expect(tokens).not.toContain("max-w-3xl");
      expect(tokens).not.toContain("max-w-4xl");
      expect(tokens).not.toContain("max-w-5xl");
    }
  });

  test("CODE_TASK_PAGE_CLASS_NAME uses a full-width flexible two-column grid without centring margins", () => {
    const tokens: Array<string> = CODE_TASK_PAGE_CLASS_NAME.split(/\s+/);
    expect(tokens).toContain("w-full");
    expect(tokens).toContain("xl:grid");
    expect(tokens).toContain("xl:grid-cols-[minmax(0,1fr)_21rem]");
    expect(tokens).toContain("2xl:grid-cols-[minmax(0,1fr)_24rem]");
    expect(tokens).not.toContain("mx-auto");
    expect(tokens).not.toContain("max-w-3xl");
    expect(tokens).not.toContain("xl:justify-center");
    expect(
      tokens.some((token: string) => {
        return token.includes("48rem");
      }),
    ).toBe(false);
  });

  /*
   * Details sticks inside its own column. In a column only as tall as Details
   * is, there is nowhere to stick: it scrolled away with the first screen of
   * a long conversation (#22181).
   */
  test("the column of Details is as tall as the conversation, so Details stays in sight beside all of it", () => {
    expect(
      CODE_TASK_PAGE_CLASS_NAME.split(/\s+/).filter((token: string) => {
        return /(^|:)items-/.test(token);
      }),
    ).toEqual([]);
    expect(CODE_TASK_DETAILS_CLASS_NAME).not.toMatch(/(^|[\s:])self-/);
  });

  test("task details sidebar and inline header facts remain mutually exclusive across the xl breakpoint", () => {
    expect(CODE_TASK_DETAILS_CLASS_NAME.split(/\s+/)).toEqual([
      "max-xl:hidden",
      "xl:block",
    ]);
    expect(CODE_TASK_HEADER_FACTS_CLASS_NAME.split(/\s+/)).toContain(
      "xl:hidden",
    );
  });
});

describe("Code > Tasks page layout and visual hierarchy", () => {
  test("uses full width with a left-aligned header, How it works button, elevated composer, and unified Tasks card", async () => {
    getRepositoriesMock.mockResolvedValue({
      repositories: [
        {
          id: REPOSITORY_ID,
          name: "oneuptime",
          mainBranchName: "master",
          provider: CodeRepositoryType.GitHub,
          isConnected: true,
          stats: { lastActivityAt: "2026-10-19T10:10:00.000Z" },
        },
      ],
      count: 1,
      facts: { total: 1, connected: 1, notConnected: 0 },
      tasksWithoutRepositoryCount: 0,
    } as never);
    getRepositoryMock.mockResolvedValue(makeRepository() as never);
    listTasksMock.mockResolvedValue({
      tasks: [makeTaskSummary()],
      count: 307,
      counts: DEFAULT_COUNTS,
    } as never);

    draw(<CodePage {...PAGE_PROPS} />);

    const home: HTMLElement = await screen.findByTestId("code-home");
    expect(home).toHaveClass("w-full");
    expect(home).not.toHaveClass("mx-auto");
    expect(home).not.toHaveClass("max-w-3xl");

    const heading: HTMLElement = screen.getByTestId("code-home-heading");
    expect(heading).toHaveTextContent("What should AI do?");
    expect(heading).not.toHaveClass("text-center");
    expect(screen.getByTestId("product-about-button")).toBeInTheDocument();

    // Composer toolbar is styled as a separated bottom strip.
    const composerToolbar: HTMLElement = screen.getByTestId(
      "code-composer-toolbar",
    );
    expect(composerToolbar).toHaveClass("border-t", "bg-gray-50");

    // Tasks card holds both the heading/count and the task list.
    const tasksSection: HTMLElement = screen.getByTestId("code-tasks");
    expect(tasksSection).not.toHaveClass("hidden");
    expect(
      await within(tasksSection).findByTestId("code-tasks-count"),
    ).toHaveTextContent("307");
    expect(
      within(tasksSection).getByTestId("code-task-list-toolbar"),
    ).toBeInTheDocument();
  });

  test("loading skeleton and no-repositories empty state also fill the full width cleanly", async () => {
    getRepositoriesMock.mockReturnValue(new Promise(() => {}) as never);

    draw(<CodePage {...PAGE_PROPS} />);

    const loading: HTMLElement = screen.getByTestId("code-home-loading");
    expect(loading).toHaveClass("w-full");
    expect(loading).not.toHaveClass("mx-auto");
    expect(loading).not.toHaveClass("max-w-3xl");

    cleanup();

    getRepositoriesMock.mockResolvedValue({
      repositories: [],
      count: 0,
      facts: { total: 0, connected: 0, notConnected: 0 },
      tasksWithoutRepositoryCount: 0,
    } as never);

    draw(<CodePage {...PAGE_PROPS} />);

    const connectCard: HTMLElement = await screen.findByTestId(
      "code-connect-github",
    );
    const wrapper: HTMLElement = connectCard.parentElement!;
    expect(wrapper).toHaveClass("w-full");
    expect(wrapper).not.toHaveClass("mx-auto");
    expect(wrapper).not.toHaveClass("max-w-3xl");
  });

  test("shows responsive 4-column example prompt grid when there are no tasks yet", async () => {
    getRepositoriesMock.mockResolvedValue({
      repositories: [
        {
          id: REPOSITORY_ID,
          name: "oneuptime",
          mainBranchName: "master",
          provider: CodeRepositoryType.GitHub,
          isConnected: true,
          stats: { lastActivityAt: "2026-10-19T10:10:00.000Z" },
        },
      ],
      count: 1,
      facts: { total: 1, connected: 1, notConnected: 0 },
      tasksWithoutRepositoryCount: 0,
    } as never);
    getRepositoryMock.mockResolvedValue(makeRepository() as never);
    listTasksMock.mockResolvedValue({
      tasks: [],
      count: 0,
      counts: {
        [CodeTaskListFilter.All]: 0,
        [CodeTaskListFilter.InProgress]: 0,
        [CodeTaskListFilter.WaitingForYou]: 0,
        [CodeTaskListFilter.PullRequestOpen]: 0,
        [CodeTaskListFilter.Failed]: 0,
        [CodeTaskListFilter.Done]: 0,
      },
    } as never);

    draw(<CodePage {...PAGE_PROPS} />);

    const examples: HTMLElement = await screen.findByTestId("code-examples");
    const grid: HTMLElement = examples.querySelector("div.grid") as HTMLElement;
    expect(grid).toHaveClass("sm:grid-cols-2", "xl:grid-cols-4");
    expect(screen.getAllByTestId("code-example")).toHaveLength(4);
  });
});

describe("CodeTaskList toolbar, filters, badges, and failed error callout", () => {
  test("renders semantic filter dots, calm zero-count dots, full-width wrap-friendly search, and structured failed row callouts", async () => {
    listTasksMock.mockResolvedValue({
      tasks: [
        makeTaskSummary(),
        makeTaskSummary({
          id: SECOND_TASK_ID,
          taskNumber: 292,
          title: "Add regression tests for host uniqueness validation",
          state: CodeTaskState.Done,
          errorMessage: undefined,
          canTryAgain: false,
          pullRequest: {
            number: 418,
            url: "https://github.com/OneUptime/oneuptime/pull/418",
            state: PullRequestState.Open,
          },
          changes: { additions: 42, deletions: 5, files: 2 },
        }),
      ],
      count: 307,
      counts: DEFAULT_COUNTS,
    } as never);

    draw(
      <CodeTaskList
        scope={{ allRepositories: true }}
        showFilters={true}
        emptyState={<div data-testid="empty">No tasks</div>}
      />,
    );

    const toolbar: HTMLElement = await screen.findByTestId(
      "code-task-list-toolbar",
    );
    expect(toolbar).toHaveClass("bg-gray-50", "border-b");

    // Failed filter (184 > 0) shows red dot; In progress (0) shows calm gray dot.
    const failedFilter: HTMLElement = screen.getByTestId(
      "code-task-filter-failed",
    );
    const inProgressFilter: HTMLElement = screen.getByTestId(
      "code-task-filter-inProgress",
    );
    expect(failedFilter.querySelector("[aria-hidden='true']")).toHaveClass(
      "bg-red-500",
    );
    expect(inProgressFilter.querySelector("[aria-hidden='true']")).toHaveClass(
      "bg-gray-400",
    );

    // Search box keeps flex-1 + min-w-[12rem] and caps only on 2xl.
    const searchBox: HTMLElement = screen.getByTestId(
      "code-task-list-search-box",
    );
    expect(searchBox).toHaveClass("flex-1", "min-w-[12rem]", "2xl:max-w-sm");

    const rows: Array<HTMLElement> = screen.getAllByTestId("code-task-row");
    expect(rows).toHaveLength(2);

    // Title keeps hover tooltip for very long exception titles.
    const failedTitle: HTMLElement = within(rows[0]!).getByTestId(
      "code-task-row-title",
    );
    expect(failedTitle).toHaveAttribute(
      "title",
      "ValueTakenException: A Host with these values already exists. Please use different values and try again.",
    );

    // Failed error sits inside a crisp bordered red callout box.
    const errorParagraph: HTMLElement = within(rows[0]!).getByTestId(
      "code-task-row-error",
    );
    expect(errorParagraph.parentElement).toHaveClass(
      "bg-red-50",
      "border-red-200",
      "rounded-lg",
    );

    // Selecting a retryable row highlights the bulk bar in indigo.
    fireEvent.click(within(rows[0]!).getByTestId("code-task-row-select"));
    const bulkBar: HTMLElement = screen.getByTestId("code-task-list-bulk");
    expect(bulkBar).toHaveClass("bg-indigo-50", "border-indigo-200");
    expect(bulkBar).toHaveTextContent("1 selected");
  });
});

describe("Code Task Detail page layout and card framing", () => {
  beforeEach(() => {
    goTo(`/dashboard/${PROJECT_ID}/code/tasks/${TASK_ID}`);
  });

  test("renders full-width two-column layout with elevated header card, card-framed turns, and structured Details rail", async () => {
    getTaskMock.mockResolvedValue({
      task: makeTaskSummary(),
      repository: makeRepository().repository,
      turns: [makeTurn()],
      canAsk: true,
      blocker: null,
    } as never);

    draw(<CodeTaskConversation {...PAGE_PROPS} />);

    const main: HTMLElement = await screen.findByTestId("code-task-main");
    const gridWrapper: HTMLElement = main.parentElement!;
    expect(gridWrapper.className).toBe(CODE_TASK_PAGE_CLASS_NAME);
    expect(gridWrapper).toHaveClass("w-full", "xl:grid");
    expect(gridWrapper).not.toHaveClass("mx-auto");
    expect(gridWrapper).not.toHaveClass("max-w-3xl");

    // Header is an elevated white card matching the Details sidebar.
    const header: HTMLElement = screen.getByTestId("code-task-header");
    expect(header).toHaveClass(
      "rounded-2xl",
      "border",
      "border-gray-200",
      "bg-white",
      "shadow-sm",
    );
    expect(header).toHaveTextContent("#293");
    expect(header).toHaveTextContent("Fix Exception");

    // Origin and AI reply turns are cleanly framed cards.
    expect(screen.getByTestId("code-turn-origin")).toHaveClass(
      "rounded-2xl",
      "border",
      "bg-white",
      "shadow-sm",
    );
    const reply: HTMLElement = screen.getByTestId("code-turn-reply");
    expect(reply).toHaveClass("rounded-2xl", "border", "bg-white", "shadow-sm");

    // Log button is cleanly styled as a bordered badge link.
    const logLink: HTMLElement = within(reply).getByRole("link", {
      name: "Log",
    });
    expect(logLink).toHaveClass("bg-gray-50", "ring-1", "ring-gray-200");

    // Details sidebar is a sticky structured card with divided rows.
    const details: HTMLElement = screen.getByTestId("code-task-details");
    expect(details).toHaveClass("max-xl:hidden", "xl:block");
    expect(details.firstElementChild).toHaveClass(
      ...PANEL_BESIDE_PAGE_FROM_XL_CLASS_NAME.split(" "),
    );
    expect(
      within(details).getByRole("heading", { name: "Details" }),
    ).toBeInTheDocument();
    expect(details.querySelector("dl")).toHaveClass(
      "divide-y",
      "divide-gray-100",
    );
  });

  test("user request bubble stays right-aligned with comfortable max width on wide screens", async () => {
    getTaskMock.mockResolvedValue({
      task: makeTaskSummary({
        recipe: CodeFixTaskType.CodeRequest,
        state: CodeTaskState.Done,
        origin: { type: CodeTaskOriginType.Request, label: "Ada Lovelace" },
      }),
      repository: makeRepository().repository,
      turns: [
        makeTurn({
          recipe: CodeFixTaskType.CodeRequest,
          status: AIRunStatus.Completed,
          state: CodeTaskState.Done,
          requestedBy: { id: "user-1", name: "Ada Lovelace" },
          request: {
            message: "Upgrade express to version 5 and fix route types.",
            context: [],
          },
          outcome: {
            summary: "Updated Express and fixed route types.",
            filesChanged: [],
          },
          errorMessage: undefined,
        }),
      ],
      canAsk: true,
      blocker: null,
    } as never);

    draw(<CodeTaskConversation {...PAGE_PROPS} />);

    const bubble: HTMLElement = await screen.findByTestId(
      "code-turn-request-message",
    );
    expect(bubble).toHaveClass("xl:max-w-3xl");
  });

  test("production review task page uses full width and elevated header card", async () => {
    getTaskMock.mockResolvedValue({
      task: makeTaskSummary({
        recipe: CodeFixTaskType.GitHubPullRequestProductionReview,
        state: CodeTaskState.Done,
        title: "Refactor checkout retries",
        origin: {
          type: CodeTaskOriginType.GitHubPullRequest,
          label: "#42",
          url: "https://github.com/OneUptime/oneuptime/pull/42",
        },
      }),
      repository: makeRepository().repository,
      turns: [
        makeTurn({
          recipe: CodeFixTaskType.GitHubPullRequestProductionReview,
          status: AIRunStatus.Completed,
          state: CodeTaskState.Done,
          errorMessage: undefined,
        }),
      ],
      canAsk: true,
      blocker: null,
    } as never);

    draw(<CodeTaskConversation {...PAGE_PROPS} />);

    const header: HTMLElement = await screen.findByTestId("code-task-header");
    expect(header).toHaveClass(
      "rounded-2xl",
      "border",
      "bg-white",
      "shadow-sm",
    );
    expect(header.parentElement).toHaveClass("w-full");
    expect(header.parentElement).not.toHaveClass("max-w-3xl");
  });
});

describe("Sibling Code pages use full width consistently", () => {
  test("Repository > Tasks page fills the full width with unified Tasks card header", async () => {
    goTo(`/dashboard/${PROJECT_ID}/code/repositories/${REPOSITORY_ID}`);
    getRepositoryMock.mockResolvedValue(makeRepository() as never);
    listTasksMock.mockResolvedValue({
      tasks: [makeTaskSummary()],
      count: 1,
      counts: {
        ...DEFAULT_COUNTS,
        [CodeTaskListFilter.All]: 1,
        [CodeTaskListFilter.Failed]: 1,
        [CodeTaskListFilter.Done]: 0,
      },
    } as never);

    draw(<CodeRepositoryTasks {...PAGE_PROPS} />);

    const tasksSection: HTMLElement = await screen.findByTestId("code-tasks");
    const wrapper: HTMLElement = tasksSection.parentElement!;
    expect(wrapper).toHaveClass("w-full");
    expect(wrapper).not.toHaveClass("mx-auto");
    expect(wrapper).not.toHaveClass("max-w-5xl");
    expect(
      await within(tasksSection).findByTestId("code-tasks-count"),
    ).toHaveTextContent("1");
  });

  test("Repository > Production Reviews page fills the full width for supported and unsupported hosts", async () => {
    goTo(
      `/dashboard/${PROJECT_ID}/code/repositories/${REPOSITORY_ID}/production-reviews`,
    );
    getRepositoryMock.mockResolvedValue(makeRepository() as never);
    listTasksMock.mockResolvedValue({
      tasks: [],
      count: 0,
    } as never);

    draw(<CodeRepositoryProductionReviews {...PAGE_PROPS} />);

    const reviews: HTMLElement = await screen.findByTestId(
      "code-production-reviews",
    );
    expect(reviews).toHaveClass("w-full");
    expect(reviews).not.toHaveClass("mx-auto");
    expect(reviews).not.toHaveClass("max-w-3xl");
    expect(screen.getByTestId("code-production-reviews-status")).toHaveClass(
      "rounded-2xl",
    );

    cleanup();

    getRepositoryMock.mockResolvedValue(
      makeRepository({ provider: CodeRepositoryType.Git }) as never,
    );

    draw(<CodeRepositoryProductionReviews {...PAGE_PROPS} />);

    await waitFor(() => {
      expect(
        screen.getByTestId("code-production-reviews-no-pull-requests"),
      ).toBeInTheDocument();
    });
    const unsupportedWrapper: HTMLElement = screen.getByTestId(
      "code-production-reviews",
    );
    expect(unsupportedWrapper).toHaveClass("w-full");
    expect(unsupportedWrapper).not.toHaveClass("max-w-3xl");
  });
});
