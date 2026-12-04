import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import {
  RUNBOOK_ACTIVE_POLL_INTERVAL_MS,
  RUNBOOK_WAITING_POLL_INTERVAL_MS,
  formatRunbookDuration,
  getDurationBetweenMs,
  getExecutionPollIntervalMs,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Runbook/RunbookDuration";
import ExecutionView from "../../../../App/FeatureSet/Dashboard/src/Pages/Runbook/View/ExecutionView";
import RunbookExecution from "../../../Models/DatabaseModels/RunbookExecution";
import Route from "../../../Types/API/Route";
import { JSONArray } from "../../../Types/JSON";
import RunbookExecutionStatus from "../../../Types/Runbook/RunbookExecutionStatus";
import { RunbookStepExecutionState } from "../../../Types/Runbook/RunbookStepExecution";
import RunbookStepExecutionStatus from "../../../Types/Runbook/RunbookStepExecutionStatus";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import { createTranslator, Translator } from "../../../Types/Translator";
import Clipboard from "../../../UI/Utils/Clipboard";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { goTo, PROJECT_ID } from "./SideMenuHarness";
import {
  advance,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";
import { Deferred, deferred } from "./TimeRangeZoomPageHarness";

const RUNBOOK_ID: string = "77777777-0000-4000-8000-0000000000e1";
const EXECUTION_ID: string = "88888888-0000-4000-8000-0000000000e1";
const NOW: Date = new Date("2026-10-27T10:05:00.000Z");

let visibilityState: DocumentVisibilityState = "visible";

function setDocumentVisibility(next: DocumentVisibilityState): void {
  visibilityState = next;
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: (): DocumentVisibilityState => {
      return visibilityState;
    },
  });
}

function makeExecution(options: {
  status: RunbookExecutionStatus;
  startedAt?: Date;
  completedAt?: Date;
  stepExecutions?: Array<RunbookStepExecutionState>;
}): RunbookExecution {
  const execution: RunbookExecution = new RunbookExecution();
  execution._id = EXECUTION_ID;
  execution.status = options.status;
  if (options.startedAt !== undefined) {
    execution.startedAt = options.startedAt;
  }
  if (options.completedAt !== undefined) {
    execution.completedAt = options.completedAt;
  }
  execution.stepExecutions = (options.stepExecutions || [
    {
      step: {
        id: "step-1",
        order: 0,
        title: "Check cluster",
        type: RunbookStepType.Bash,
        config: {},
      },
      status: RunbookStepExecutionStatus.Running,
      startedAt: new Date(NOW.getTime() - 4_500).toISOString(),
    },
  ]) as unknown as JSONArray;
  return execution;
}

type GetItem = (
  ...args: Parameters<typeof ModelAPI.getItem>
) => ReturnType<typeof ModelAPI.getItem>;

function stubExecutionApi(
  resolver: () => RunbookExecution,
): SpyInstance<GetItem> {
  goTo(
    `/dashboard/${PROJECT_ID}/runbooks/${RUNBOOK_ID}/executions/${EXECUTION_ID}`,
  );

  const getItemSpy: SpyInstance<GetItem> = jest
    .spyOn(ModelAPI, "getItem")
    .mockImplementation((async () => {
      return resolver();
    }) as unknown as typeof ModelAPI.getItem);

  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 100,
  } as never);

  return getItemSpy;
}

beforeEach(() => {
  setDocumentVisibility("visible");
  /*
   * The poll spreads each read by up to 10% either way (#12692); pinned at
   * the middle, it reads exactly on its interval.
   */
  tickOnTheInterval();
});

afterEach(() => {
  cleanup();
  setDocumentVisibility("visible");
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("RunbookDuration helpers", () => {
  test("chooses adaptive polling intervals by execution status", () => {
    expect(getExecutionPollIntervalMs(RunbookExecutionStatus.Running)).toBe(
      RUNBOOK_ACTIVE_POLL_INTERVAL_MS,
    );
    expect(getExecutionPollIntervalMs(RunbookExecutionStatus.Scheduled)).toBe(
      RUNBOOK_ACTIVE_POLL_INTERVAL_MS,
    );
    expect(
      getExecutionPollIntervalMs(RunbookExecutionStatus.WaitingForManualStep),
    ).toBe(RUNBOOK_WAITING_POLL_INTERVAL_MS);
    expect(
      getExecutionPollIntervalMs(RunbookExecutionStatus.Completed),
    ).toBeNull();
    expect(
      getExecutionPollIntervalMs(RunbookExecutionStatus.Failed),
    ).toBeNull();
    expect(
      getExecutionPollIntervalMs(RunbookExecutionStatus.Cancelled),
    ).toBeNull();
  });

  test("computes non-negative durations and formats in reader's language", () => {
    const start: string = "2026-10-27T10:00:00.000Z";
    const end: string = "2026-10-27T10:02:15.000Z";
    const translator: Translator = createTranslator(undefined, "en");

    expect(getDurationBetweenMs(start, end)).toBe(135_000);
    expect(getDurationBetweenMs(end, start)).toBeNull();
    expect(getDurationBetweenMs(undefined, end)).toBeNull();
    expect(formatRunbookDuration(translator, 420).replace(/\u00a0/g, " ")).toBe(
      "420 ms",
    );
    expect(
      formatRunbookDuration(translator, 135_000).replace(/\u00a0/g, " "),
    ).toBe("2m 15s");
  });
});

describe("ExecutionView adaptive polling, durations and output copy", () => {
  test("polls every 2s while Running, pauses while hidden, and refreshes at once when shown again", async () => {
    jest.useFakeTimers({ now: NOW });

    const execution: RunbookExecution = makeExecution({
      status: RunbookExecutionStatus.Running,
      startedAt: new Date(NOW.getTime() - 10_000),
    });

    const getItemSpy: SpyInstance<GetItem> = stubExecutionApi(() => {
      return execution;
    });

    render(
      <MemoryRouter>
        <ExecutionView
          pageRoute={new Route("/runbooks/executions")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    await screen.findByTestId("runbook-execution-live-status");
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    expect(
      screen.getByTestId("runbook-execution-live-status"),
    ).toHaveTextContent("Auto-refreshing every 2 seconds.");
    expect(
      screen.getByText(
        "Steps are running. This page refreshes every 2 seconds — or hit Refresh now.",
      ),
    ).toBeInTheDocument();

    // Advances 2s while visible -> polls once.
    await act(async () => {
      jest.advanceTimersByTime(RUNBOOK_ACTIVE_POLL_INTERVAL_MS);
    });
    expect(getItemSpy).toHaveBeenCalledTimes(2);

    // Hide the tab -> no polling occurs even across multiple intervals.
    setDocumentVisibility("hidden");
    fireEvent(document, new Event("visibilitychange"));

    await act(async () => {
      jest.advanceTimersByTime(RUNBOOK_ACTIVE_POLL_INTERVAL_MS * 4);
    });
    expect(getItemSpy).toHaveBeenCalledTimes(2);

    // Returning to visible triggers an immediate refresh.
    setDocumentVisibility("visible");
    await act(async () => {
      fireEvent(document, new Event("visibilitychange"));
    });
    expect(getItemSpy).toHaveBeenCalledTimes(3);
  });

  test("backs off polling to 15s while WaitingForManualStep and updates caption", async () => {
    jest.useFakeTimers({ now: NOW });

    const execution: RunbookExecution = makeExecution({
      status: RunbookExecutionStatus.WaitingForManualStep,
      startedAt: new Date(NOW.getTime() - 20_000),
      stepExecutions: [
        {
          step: {
            id: "step-manual",
            order: 0,
            title: "Confirm failover",
            type: RunbookStepType.Manual,
            config: {},
          },
          status: RunbookStepExecutionStatus.WaitingForUser,
          startedAt: new Date(NOW.getTime() - 10_000).toISOString(),
        },
      ],
    });

    const getItemSpy: SpyInstance<GetItem> = stubExecutionApi(() => {
      return execution;
    });

    render(
      <MemoryRouter>
        <ExecutionView
          pageRoute={new Route("/runbooks/executions")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    await screen.findByText("Confirm failover");
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    // At 2s it has NOT polled yet.
    await act(async () => {
      jest.advanceTimersByTime(RUNBOOK_ACTIVE_POLL_INTERVAL_MS * 3);
    });
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    // At 15s total it polls once.
    await act(async () => {
      jest.advanceTimersByTime(
        RUNBOOK_WAITING_POLL_INTERVAL_MS - RUNBOOK_ACTIVE_POLL_INTERVAL_MS * 3,
      );
    });
    expect(getItemSpy).toHaveBeenCalledTimes(2);
  });

  test("shows per-step duration pills, retains total elapsed duration after completion, and copies terminal & AI outputs", async () => {
    const copySpy: SpyInstance<typeof Clipboard.copyToClipboard> = jest
      .spyOn(Clipboard, "copyToClipboard")
      .mockResolvedValue(true);

    const execution: RunbookExecution = makeExecution({
      status: RunbookExecutionStatus.Completed,
      startedAt: new Date("2026-10-27T10:00:00.000Z"),
      completedAt: new Date("2026-10-27T10:01:45.000Z"),
      stepExecutions: [
        {
          step: {
            id: "step-bash",
            order: 0,
            title: "Restart nginx",
            type: RunbookStepType.Bash,
            config: {},
          },
          status: RunbookStepExecutionStatus.Completed,
          startedAt: "2026-10-27T10:00:00.000Z",
          completedAt: "2026-10-27T10:00:03.250Z",
          output: "nginx restarted ok",
        },
        {
          step: {
            id: "step-ai",
            order: 1,
            title: "Summarize incident",
            type: RunbookStepType.AI,
            config: {},
          },
          status: RunbookStepExecutionStatus.Completed,
          startedAt: "2026-10-27T10:00:04.000Z",
          completedAt: "2026-10-27T10:01:45.000Z",
          output: "## Root Cause\nConnection pool exhausted.",
        },
      ],
    });

    stubExecutionApi(() => {
      return execution;
    });

    render(
      <MemoryRouter>
        <ExecutionView
          pageRoute={new Route("/runbooks/executions")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    // Retained total elapsed duration visible in summary tile alongside completion time.
    const totalDuration: HTMLElement = await screen.findByTestId(
      "runbook-execution-total-duration",
    );
    expect(totalDuration).toHaveTextContent("Duration: 1m 45s");

    // Per-step duration pills beside each step status badge.
    expect(
      screen.getByTestId("runbook-execution-step-0-duration"),
    ).toHaveTextContent("3.3s");
    expect(
      screen.getByTestId("runbook-execution-step-1-duration"),
    ).toHaveTextContent("1m 41s");

    // Copy button on terminal <pre> output.
    const copyTerminal: HTMLElement = screen.getByTestId(
      "runbook-execution-step-0-copy-output",
    );
    fireEvent.click(copyTerminal);
    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledWith("nginx restarted ok");
    });

    // Copy button on AI markdown response block.
    const copyAi: HTMLElement = screen.getByTestId(
      "runbook-execution-step-1-copy-output",
    );
    fireEvent.click(copyAi);
    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledWith(
        "## Root Cause\nConnection pool exhausted.",
      );
    });
  });
});

/*
 * #12692: a run's page reads it again through useVisibilityAwareInterval.
 * It kept a setInterval of its own, stopped by hand while the tab was
 * hidden, and read at once on every return to the tab, however short the
 * glance away - every 2 seconds while steps run, every 15 while a step
 * waits for a person, and not at all once the run is done.
 */
describe("ExecutionView polling while the tab is hidden", () => {
  const MINUTE_MS: number = 60 * 1000;

  function renderPage(): void {
    render(
      <MemoryRouter>
        <ExecutionView
          pageRoute={new Route("/runbooks/executions")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );
  }

  function runningExecution(): RunbookExecution {
    return makeExecution({
      status: RunbookExecutionStatus.Running,
      startedAt: new Date(NOW.getTime() - 10_000),
    });
  }

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW });
  });

  test("hidden for an hour it reads nothing; shown again, once at once, and again 2 seconds later", async () => {
    const getItemSpy: SpyInstance<GetItem> = stubExecutionApi(() => {
      return runningExecution();
    });

    renderPage();

    await screen.findByTestId("runbook-execution-live-status");
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    await setTabVisibility("hidden");
    await advance(60 * MINUTE_MS);
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    await setTabVisibility("visible");
    expect(getItemSpy).toHaveBeenCalledTimes(2);

    await advance(RUNBOOK_ACTIVE_POLL_INTERVAL_MS - 500);
    expect(getItemSpy).toHaveBeenCalledTimes(2);
    await advance(500);
    expect(getItemSpy).toHaveBeenCalledTimes(3);
  });

  test("a read that outlasts the 2 seconds is left to land: no read starts on top of it", async () => {
    const execution: RunbookExecution = runningExecution();
    const getItemSpy: SpyInstance<GetItem> = stubExecutionApi(() => {
      return execution;
    });

    renderPage();

    await screen.findByTestId("runbook-execution-live-status");

    const held: Deferred<RunbookExecution> = deferred<RunbookExecution>();
    getItemSpy.mockImplementation((() => {
      return held.promise;
    }) as unknown as typeof ModelAPI.getItem);

    await advance(RUNBOOK_ACTIVE_POLL_INTERVAL_MS);
    expect(getItemSpy).toHaveBeenCalledTimes(2);

    // Ten seconds go by while it runs: not a read among them.
    await advance(5 * RUNBOOK_ACTIVE_POLL_INTERVAL_MS);
    expect(getItemSpy).toHaveBeenCalledTimes(2);

    getItemSpy.mockImplementation((async () => {
      return execution;
    }) as unknown as typeof ModelAPI.getItem);
    await act(async () => {
      held.resolve(execution);
    });

    // The next 2 seconds read once more, not the five it skipped.
    await advance(RUNBOOK_ACTIVE_POLL_INTERVAL_MS);
    expect(getItemSpy).toHaveBeenCalledTimes(3);
  });

  test("a glance away within a wait's 15 seconds reads nothing extra: the next read still comes when the 15 seconds are up", async () => {
    const getItemSpy: SpyInstance<GetItem> = stubExecutionApi(() => {
      return makeExecution({
        status: RunbookExecutionStatus.WaitingForManualStep,
        startedAt: new Date(NOW.getTime() - 20_000),
        stepExecutions: [
          {
            step: {
              id: "step-manual",
              order: 0,
              title: "Confirm failover",
              type: RunbookStepType.Manual,
              config: {},
            },
            status: RunbookStepExecutionStatus.WaitingForUser,
            startedAt: new Date(NOW.getTime() - 10_000).toISOString(),
          },
        ],
      });
    });

    renderPage();

    await screen.findByText("Confirm failover");
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    // Away for five seconds, five seconds into the wait.
    await advance(5_000);
    await setTabVisibility("hidden");
    await advance(5_000);
    await setTabVisibility("visible");
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    await advance(RUNBOOK_WAITING_POLL_INTERVAL_MS - 10_000 - 500);
    expect(getItemSpy).toHaveBeenCalledTimes(1);
    await advance(500);
    expect(getItemSpy).toHaveBeenCalledTimes(2);
  });

  test("once the run is done it is read no more", async () => {
    let status: RunbookExecutionStatus = RunbookExecutionStatus.Running;
    const getItemSpy: SpyInstance<GetItem> = stubExecutionApi(() => {
      return makeExecution({
        status: status,
        startedAt: new Date(NOW.getTime() - 10_000),
      });
    });

    renderPage();

    await screen.findByTestId("runbook-execution-live-status");

    status = RunbookExecutionStatus.Completed;
    await advance(RUNBOOK_ACTIVE_POLL_INTERVAL_MS);
    expect(getItemSpy).toHaveBeenCalledTimes(2);

    await advance(60 * MINUTE_MS);
    expect(getItemSpy).toHaveBeenCalledTimes(2);
  });
});
