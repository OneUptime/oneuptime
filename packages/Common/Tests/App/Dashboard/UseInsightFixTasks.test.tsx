import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, renderHook } from "@testing-library/react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * THE FIX TASKS OF THE INSIGHTS A PAGE SHOWS (useInsightFixTasks), read
 * together - and again every 15 seconds while any of them is still moving,
 * so what an insight says of its fix keeps up with the task.
 *
 * #12692: that read ran on a setInterval of its own, on and on in a tab left
 * hidden for as long as a fix was being written. It runs on
 * useVisibilityAwareInterval now: nothing while the tab is hidden, once when
 * it is shown again, and nothing more while a read outlasts the 15 seconds.
 * Driven through the real hook; only Code's read of the tasks
 * (CodeApi.getTaskSummaries) is stood in for.
 */

const getTaskSummariesMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeApi",
  () => {
    return {
      __esModule: true,
      default: {
        getTaskSummaries: (...args: Array<unknown>) => {
          return getTaskSummariesMock(...args);
        },
      },
    };
  },
);

import useInsightFixTasks, {
  INSIGHT_FIX_TASK_POLL_MS,
  InsightFixTasks,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AIInsights/UseInsightFixTasks";
import CodeFixTaskType from "../../../Types/AI/CodeFixTaskType";
import {
  CodeTaskOriginType,
  CodeTaskState,
  CodeTaskSummaryJSON,
} from "../../../Types/AI/CodeTask";

const MINUTE: number = 60_000;
const TASK_ID: string = "4a5b6c7d-8e9f-4a0b-9c1d-2e3f4a5b6c7d";

function fixTask(state: CodeTaskState): CodeTaskSummaryJSON {
  return {
    id: TASK_ID,
    taskNumber: 7,
    title: "Guard the null customer in checkout",
    recipe: CodeFixTaskType.FixException,
    state: state,
    isQueued: false,
    createdAt: "2026-12-01T10:00:00.000Z",
    lastActivityAt: "2026-12-01T10:05:00.000Z",
    startedAt: "2026-12-01T10:00:30.000Z",
    origin: { type: CodeTaskOriginType.Request, label: "Ada Lovelace" },
    turnCount: 1,
  } as CodeTaskSummaryJSON;
}

// Every read answers with the task in this state, unless a test holds them.
let answerState: CodeTaskState = CodeTaskState.Working;

function reads(): number {
  return getTaskSummariesMock.mock.calls.length;
}

async function drawHook(): Promise<{ current: InsightFixTasks }> {
  let hook: { current: InsightFixTasks } | null = null;

  await act(async () => {
    hook = renderHook((): InsightFixTasks => {
      return useInsightFixTasks([TASK_ID]);
    }).result;
  });

  return hook!;
}

beforeEach(() => {
  jest.useFakeTimers();
  // Each read comes exactly on its interval: no spread either way.
  tickOnTheInterval();
  answerState = CodeTaskState.Working;
  getTaskSummariesMock.mockReset();
  getTaskSummariesMock.mockImplementation(async () => {
    return [fixTask(answerState)];
  });
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

describe("useInsightFixTasks", () => {
  test("reads the tasks at once, every 15 seconds while one is moving, and no more once none is", async () => {
    const hook: { current: InsightFixTasks } = await drawHook();
    expect(reads()).toBe(1);
    expect(getTaskSummariesMock).toHaveBeenCalledWith([TASK_ID]);
    expect(hook.current.tasks.get(TASK_ID)?.state).toBe(CodeTaskState.Working);

    await advance(INSIGHT_FIX_TASK_POLL_MS - 1_000);
    expect(reads()).toBe(1);
    await advance(1_000);
    expect(reads()).toBe(2);

    // The fix is done: the next read says so, and the reads stop.
    answerState = CodeTaskState.Done;
    await advance(INSIGHT_FIX_TASK_POLL_MS);
    expect(reads()).toBe(3);
    expect(hook.current.tasks.get(TASK_ID)?.state).toBe(CodeTaskState.Done);

    await advance(10 * MINUTE);
    expect(reads()).toBe(3);
  });

  test("hidden for an hour it reads nothing; shown again, once at once, and again 15 seconds later", async () => {
    await drawHook();
    expect(reads()).toBe(1);

    await setTabVisibility("hidden");
    await advance(60 * MINUTE);
    expect(reads()).toBe(1);

    await setTabVisibility("visible");
    expect(reads()).toBe(2);

    await advance(INSIGHT_FIX_TASK_POLL_MS - 1_000);
    expect(reads()).toBe(2);
    await advance(1_000);
    expect(reads()).toBe(3);
  });

  test("a read that outlasts the 15 seconds is left to land: no read starts on top of it", async () => {
    const hook: { current: InsightFixTasks } = await drawHook();
    expect(reads()).toBe(1);

    // From now on a read answers only when the test says.
    const answers: Array<() => void> = [];
    getTaskSummariesMock.mockImplementation(() => {
      return new Promise((resolve: (value: unknown) => void) => {
        answers.push((): void => {
          resolve([fixTask(CodeTaskState.Working)]);
        });
      });
    });

    await advance(INSIGHT_FIX_TASK_POLL_MS);
    expect(reads()).toBe(2);

    // A minute goes by while it runs: not a read among them.
    await advance(4 * INSIGHT_FIX_TASK_POLL_MS);
    expect(reads()).toBe(2);

    await act(async () => {
      answers.shift()!();
    });
    await advance(0);
    expect(hook.current.tasks.get(TASK_ID)?.state).toBe(CodeTaskState.Working);

    // The next 15 seconds read once more, not the four it skipped.
    await advance(INSIGHT_FIX_TASK_POLL_MS);
    expect(reads()).toBe(3);
  });
});
