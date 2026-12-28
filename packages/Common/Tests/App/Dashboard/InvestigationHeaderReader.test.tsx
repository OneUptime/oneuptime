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
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import InvestigationHeaderReader, {
  ComponentProps as ReaderProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AI/InvestigationHeaderReader";
import {
  MAX_DISCOVERY_POLLS,
  POLL_INTERVAL_MS,
  SETTLED_POLL_INTERVAL_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AI/InvestigationPolling";
import { getInvestigationReportSummaryText } from "../../../../App/FeatureSet/Dashboard/src/Components/AI/InvestigationReport/InvestigationReportData";
import AIRunHumanVerdict from "../../../Types/AI/AIRunHumanVerdict";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { Tab } from "../../../UI/Components/Tabs/Tab";
import Tabs, {
  resetClaimedTabUrlParams,
} from "../../../UI/Components/Tabs/Tabs";
import MountWhenTabOpened, {
  TabPanelOpenedContext,
} from "../../../UI/Components/Tabs/MountWhenTabOpened";

/*
 * #12512: THE INCIDENT AND ALERT HEADER'S AI STATUS, READ ON ITS OWN.
 *
 * The header leads with the AI investigation's status, its report's
 * summary and a responder's verdict on it. They came from the AI card on
 * "Telemetry & AI", kept mounted, hidden, for them alone: every open of an
 * incident or an alert read the whole investigation - its events, report,
 * evidence and references - for a tab most responders never open. The card
 * now mounts when its tab is opened, and until then InvestigationHeaderReader
 * reads what the header shows, and nothing else, at the card's cadence.
 */

const postMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>) => {
        return postMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: (): JSONObject => {
        return {};
      },
    },
  };
});

const INCIDENT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const ALERT_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const RUN_ID: string = "33333333-3333-4333-8333-333333333333";
const NEXT_RUN_ID: string = "44444444-4444-4444-8444-444444444444";
const TLDR: string = "Checkout is failing: the database pool is exhausted.";
const REPORT_SUMMARY: string =
  "The checkout pool was **exhausted** by a deploy that cut `DB_POOL_MAX`.";

interface PostRequest {
  url: { toString: () => string };
  data: JSONObject;
}

interface Answer {
  data: JSONObject;
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
}

function createDeferred<T>(): Deferred<T> {
  let resolvePromise: ((value: T) => void) | undefined;
  const promise: Promise<T> = new Promise<T>((resolve: (value: T) => void) => {
    resolvePromise = resolve;
  });

  return {
    promise,
    resolve: (value: T): void => {
      resolvePromise!(value);
    },
  };
}

// The server's summary answer (AIInvestigationAPI's sendInvestigationSummary).
function summaryAnswer(data: {
  status?: AIRunStatus | null | undefined;
  runId?: string | undefined;
  hasReport?: boolean | undefined;
  isAnalysisPending?: boolean | undefined;
  analysisTldr?: string | null | undefined;
  reportSummary?: string | null | undefined;
  humanVerdict?: AIRunHumanVerdict | null | undefined;
  isReportUnchanged?: boolean | undefined;
}): Answer {
  const status: AIRunStatus | null =
    data.status === undefined ? AIRunStatus.Completed : data.status;

  return {
    data: {
      isSummary: true,
      run: status
        ? {
            _id: data.runId || RUN_ID,
            status,
            humanVerdict: data.humanVerdict || null,
          }
        : null,
      hasReport: data.hasReport === true,
      isAnalysisPending: data.isAnalysisPending === true,
      analysisTldr: data.analysisTldr ?? null,
      ...(data.isReportUnchanged
        ? { isReportUnchanged: true }
        : { reportSummary: data.reportSummary ?? null }),
    },
  };
}

function reportAnswer(
  changes: Parameters<typeof summaryAnswer>[0] = {},
): Answer {
  return summaryAnswer({
    status: AIRunStatus.Completed,
    hasReport: true,
    analysisTldr: TLDR,
    ...changes,
  });
}

function noRunAnswer(): Answer {
  return summaryAnswer({ status: null });
}

interface Callbacks {
  onStatusChange: MockFunction;
  onReportSummaryChange: MockFunction;
  onVerdictChange: MockFunction;
  onAnalysisAvailable: MockFunction;
}

function callbacks(): Callbacks {
  return {
    onStatusChange: getJestMockFunction(),
    onReportSummaryChange: getJestMockFunction(),
    onVerdictChange: getJestMockFunction(),
    onAnalysisAvailable: getJestMockFunction(),
  };
}

function readerElement(
  handed: Callbacks,
  props: Partial<ReaderProps> = {},
): React.ReactElement {
  return (
    <InvestigationHeaderReader
      subjectType="incident"
      subjectId={INCIDENT_ID}
      onStatusChange={handed.onStatusChange}
      onReportSummaryChange={handed.onReportSummaryChange}
      onVerdictChange={handed.onVerdictChange}
      onAnalysisAvailable={handed.onAnalysisAvailable}
      {...props}
    />
  );
}

// In a kept-mounted tab panel whose tab is (or is not) opened.
function inPanel(
  isTabOpened: boolean,
  element: React.ReactElement,
): React.ReactElement {
  return (
    <TabPanelOpenedContext.Provider value={isTabOpened}>
      {element}
    </TabPanelOpenedContext.Provider>
  );
}

function renderReader(
  handed: Callbacks,
  props: Partial<ReaderProps> = {},
): ReturnType<typeof render> {
  return render(inPanel(false, readerElement(handed, props)));
}

function reads(): number {
  return postMock.mock.calls.length;
}

function requestAt(index: number): PostRequest {
  return postMock.mock.calls[index]![0] as PostRequest;
}

function lastCall(callback: MockFunction): unknown {
  const calls: Array<Array<unknown>> = callback.mock.calls as Array<
    Array<unknown>
  >;
  return calls[calls.length - 1]?.[0];
}

function handedValues(callback: MockFunction): Array<unknown> {
  return (callback.mock.calls as Array<Array<unknown>>).map(
    (call: Array<unknown>): unknown => {
      return call[0];
    },
  );
}

async function flush(): Promise<void> {
  await act(async (): Promise<void> => {
    for (let index: number = 0; index < 6; index++) {
      await Promise.resolve();
    }
  });
}

async function tick(milliseconds: number): Promise<void> {
  await act(async (): Promise<void> => {
    jest.advanceTimersByTime(milliseconds);
    for (let index: number = 0; index < 6; index++) {
      await Promise.resolve();
    }
  });
}

/*
 * The quick looks, each answered before the next: a look still on its way
 * holds the next back (useVisibilityAwareInterval).
 */
async function takeQuickLooks(count: number): Promise<void> {
  for (let index: number = 0; index < count; index++) {
    await tick(POLL_INTERVAL_MS);
  }
}

let visibility: DocumentVisibilityState = "visible";

function setVisibility(state: DocumentVisibilityState): void {
  visibility = state;
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
}

beforeEach(() => {
  jest.useFakeTimers();
  /*
   * Each look is spread by up to 10% either way (InvestigationPolling).
   * Pinned at the middle, every look comes exactly on its interval.
   */
  jest.spyOn(Math, "random").mockReturnValue(0.5);
  visibility = "visible";
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: (): DocumentVisibilityState => {
      return visibility;
    },
  });
  postMock.mockReset();
  postMock.mockResolvedValue(noRunAnswer() as never);
  resetClaimedTabUrlParams();
  window.history.replaceState(null, "", "/");
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  (Math.random as unknown as MockFunction).mockRestore();
  delete (document as unknown as { visibilityState?: unknown }).visibilityState;
  resetClaimedTabUrlParams();
  window.history.replaceState(null, "", "/");
});

describe("InvestigationHeaderReader reads what the header shows, and nothing else", () => {
  test("asks for the summary alone, and hands the status, the summary and the verdict to the page", async () => {
    postMock.mockResolvedValue(
      reportAnswer({ humanVerdict: AIRunHumanVerdict.Confirmed }) as never,
    );
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();

    expect(reads()).toBe(1);
    expect(requestAt(0).url.toString()).toMatch(
      /\/ai-investigation\/incident$/,
    );
    expect(requestAt(0).data).toEqual({
      incidentId: INCIDENT_ID.toString(),
      summaryOnly: true,
    });
    expect(handedValues(handed.onStatusChange)).toEqual([
      AIRunStatus.Completed,
    ]);
    expect(handedValues(handed.onReportSummaryChange)).toEqual([TLDR]);
    expect(handedValues(handed.onVerdictChange)).toEqual([
      AIRunHumanVerdict.Confirmed,
    ]);
    // The report is out: the page reads its feed again, for this run.
    expect(handedValues(handed.onAnalysisAvailable)).toEqual([RUN_ID]);
  });

  test("an alert's header asks the alert route", async () => {
    renderReader(callbacks(), { subjectType: "alert", subjectId: ALERT_ID });
    await flush();

    expect(requestAt(0).url.toString()).toMatch(/\/ai-investigation\/alert$/);
    expect(requestAt(0).data).toEqual({
      alertId: ALERT_ID.toString(),
      summaryOnly: true,
    });
  });

  test("a report without a TL;DR: the header shows the report's own Summary, as plain text, as the card would", async () => {
    postMock.mockResolvedValue(
      reportAnswer({
        analysisTldr: null,
        reportSummary: REPORT_SUMMARY,
      }) as never,
    );
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();

    const summary: unknown = lastCall(handed.onReportSummaryChange);
    expect(summary).toBe(
      getInvestigationReportSummaryText({
        analysisTldr: null,
        report: { summary: REPORT_SUMMARY },
      }),
    );
    expect(summary).toContain("exhausted");
    expect(summary).not.toContain("**");
  });

  test("no investigation: no status, no summary, no verdict, and no feed to read again", async () => {
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();

    expect(handedValues(handed.onStatusChange)).toEqual([null]);
    expect(handedValues(handed.onReportSummaryChange)).toEqual([null]);
    expect(handedValues(handed.onVerdictChange)).toEqual([null]);
    expect(handed.onAnalysisAvailable).not.toHaveBeenCalled();
  });

  test.each([
    ["a run that is going", { status: AIRunStatus.Running }],
    [
      "a run whose report is still being written",
      { status: AIRunStatus.Completed, isAnalysisPending: true },
    ],
  ])(
    "%s: its status, and neither a summary nor a verdict",
    async (_label: string, answer: Parameters<typeof summaryAnswer>[0]) => {
      postMock.mockResolvedValue(
        summaryAnswer({
          ...answer,
          humanVerdict: AIRunHumanVerdict.Confirmed,
          analysisTldr: TLDR,
        }) as never,
      );
      const handed: Callbacks = callbacks();

      renderReader(handed);
      await flush();

      expect(lastCall(handed.onStatusChange)).toBe(answer!.status);
      expect(handedValues(handed.onReportSummaryChange)).toEqual([null]);
      expect(handedValues(handed.onVerdictChange)).toEqual([null]);
      expect(handed.onAnalysisAvailable).not.toHaveBeenCalled();
    },
  );

  test("reads an older server's whole answer the same way", async () => {
    postMock.mockResolvedValue({
      data: {
        run: {
          _id: RUN_ID,
          status: AIRunStatus.Completed,
          humanVerdict: AIRunHumanVerdict.Rejected,
        },
        events: [{ _id: "e1", sequence: 1 }],
        hasEarlierEvents: false,
        analysisMarkdown: `\n**Summary** — ${REPORT_SUMMARY}\n\n**Root cause** — a deploy.\n`,
        analysisTldr: null,
        isAnalysisPending: false,
        evidence: [],
        references: [],
      },
    } as never);
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();

    expect(lastCall(handed.onStatusChange)).toBe(AIRunStatus.Completed);
    expect(lastCall(handed.onReportSummaryChange)).toContain("exhausted");
    expect(lastCall(handed.onVerdictChange)).toBe(AIRunHumanVerdict.Rejected);
    expect(handedValues(handed.onAnalysisAvailable)).toEqual([RUN_ID]);
  });
});

describe("InvestigationHeaderReader reads at the card's cadence", () => {
  test("every 2.5 seconds while the run goes, then once more when it ends, then every 30 seconds on an open record", async () => {
    postMock
      .mockResolvedValueOnce(
        summaryAnswer({ status: AIRunStatus.Running }) as never,
      )
      .mockResolvedValueOnce(
        summaryAnswer({ status: AIRunStatus.Running }) as never,
      )
      .mockResolvedValue(reportAnswer() as never);
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();
    expect(reads()).toBe(1);

    await tick(POLL_INTERVAL_MS);
    expect(reads()).toBe(2);

    await tick(POLL_INTERVAL_MS);
    expect(reads()).toBe(3);
    expect(handedValues(handed.onStatusChange)).toEqual([
      AIRunStatus.Running,
      AIRunStatus.Completed,
    ]);
    expect(lastCall(handed.onReportSummaryChange)).toBe(TLDR);

    // Settled: a much quieter watch, for a run started elsewhere.
    await tick(POLL_INTERVAL_MS * 4);
    expect(reads()).toBe(3);

    await tick(SETTLED_POLL_INTERVAL_MS);
    expect(reads()).toBe(4);
    // The report was handed on once, and its arrival once.
    expect(handedValues(handed.onReportSummaryChange)).toEqual([null, TLDR]);
    expect(handedValues(handed.onAnalysisAvailable)).toEqual([RUN_ID]);
  });

  test("a report still being written is looked for quickly, and shown when it is out", async () => {
    postMock
      .mockResolvedValueOnce(
        summaryAnswer({
          status: AIRunStatus.Completed,
          isAnalysisPending: true,
        }) as never,
      )
      .mockResolvedValue(reportAnswer() as never);
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();
    expect(handed.onAnalysisAvailable).not.toHaveBeenCalled();

    await tick(POLL_INTERVAL_MS);

    expect(reads()).toBe(2);
    expect(lastCall(handed.onReportSummaryChange)).toBe(TLDR);
    expect(handedValues(handed.onAnalysisAvailable)).toEqual([RUN_ID]);
  });

  test("on a resolved record a settled investigation is read once, and no more", async () => {
    postMock.mockResolvedValue(reportAnswer() as never);

    renderReader(callbacks(), { isRecordResolved: true });
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS * 10);

    expect(reads()).toBe(1);
  });

  test("with no run, a few quick looks for one about to be queued, then the quiet watch - or none on a resolved record", async () => {
    renderReader(callbacks());
    await flush();
    await takeQuickLooks(MAX_DISCOVERY_POLLS);

    expect(reads()).toBe(1 + MAX_DISCOVERY_POLLS);

    await tick(POLL_INTERVAL_MS * 4);
    expect(reads()).toBe(1 + MAX_DISCOVERY_POLLS);

    await tick(SETTLED_POLL_INTERVAL_MS);
    expect(reads()).toBe(2 + MAX_DISCOVERY_POLLS);

    cleanup();
    postMock.mockClear();

    renderReader(callbacks(), { isRecordResolved: true });
    await flush();
    await takeQuickLooks(MAX_DISCOVERY_POLLS);
    await tick(SETTLED_POLL_INTERVAL_MS * 10);

    expect(reads()).toBe(1 + MAX_DISCOVERY_POLLS);
  });

  test("a run that starts after the quick looks is followed at once", async () => {
    postMock.mockResolvedValue(noRunAnswer() as never);
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();
    await takeQuickLooks(MAX_DISCOVERY_POLLS);

    postMock.mockResolvedValue(
      summaryAnswer({ status: AIRunStatus.Queued }) as never,
    );
    await tick(SETTLED_POLL_INTERVAL_MS);
    expect(lastCall(handed.onStatusChange)).toBe(AIRunStatus.Queued);

    const readsSoFar: number = reads();
    await tick(POLL_INTERVAL_MS);
    expect(reads()).toBe(readsSoFar + 1);
  });

  test("reads nothing while the browser tab is hidden, and catches up once when it is shown", async () => {
    postMock.mockResolvedValue(
      summaryAnswer({ status: AIRunStatus.Running }) as never,
    );

    renderReader(callbacks());
    await flush();
    expect(reads()).toBe(1);

    setVisibility("hidden");
    await tick(POLL_INTERVAL_MS * 20);
    expect(reads()).toBe(1);

    setVisibility("visible");
    await flush();
    expect(reads()).toBe(2);
  });

  test("opened in a hidden browser tab, it reads first when the tab is shown", async () => {
    visibility = "hidden";

    renderReader(callbacks());
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS);
    expect(reads()).toBe(0);

    setVisibility("visible");
    await flush();
    expect(reads()).toBe(1);
  });

  test("a failed look keeps what the header shows, and the looks go on", async () => {
    postMock
      .mockResolvedValueOnce(
        summaryAnswer({ status: AIRunStatus.Running }) as never,
      )
      .mockResolvedValueOnce(
        new HTTPErrorResponse(500, { message: "Unavailable." }, {}) as never,
      )
      .mockRejectedValueOnce(new Error("Network down.") as never)
      .mockResolvedValue(reportAnswer() as never);
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();
    await tick(POLL_INTERVAL_MS);
    await tick(POLL_INTERVAL_MS);

    expect(reads()).toBe(3);
    expect(handedValues(handed.onStatusChange)).toEqual([AIRunStatus.Running]);

    await tick(POLL_INTERVAL_MS);

    expect(handedValues(handed.onStatusChange)).toEqual([
      AIRunStatus.Running,
      AIRunStatus.Completed,
    ]);
  });
});

describe("InvestigationHeaderReader asks only for what changed", () => {
  test("a report it holds is not sent again: the summary stays, the verdict follows the run", async () => {
    postMock
      .mockResolvedValueOnce(
        reportAnswer({
          analysisTldr: null,
          reportSummary: REPORT_SUMMARY,
        }) as never,
      )
      .mockResolvedValue(
        reportAnswer({
          analysisTldr: null,
          isReportUnchanged: true,
          humanVerdict: AIRunHumanVerdict.Confirmed,
        }) as never,
      );
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();
    const summary: unknown = lastCall(handed.onReportSummaryChange);
    expect(summary).toContain("exhausted");

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(requestAt(1).data).toEqual({
      incidentId: INCIDENT_ID.toString(),
      summaryOnly: true,
      held: {
        runId: RUN_ID,
        runStatus: AIRunStatus.Completed,
        hasReport: true,
      },
    });
    // Unchanged, so not handed on again.
    expect(handedValues(handed.onReportSummaryChange)).toEqual([summary]);
    expect(lastCall(handed.onVerdictChange)).toBe(AIRunHumanVerdict.Confirmed);
    expect(handedValues(handed.onAnalysisAvailable)).toEqual([RUN_ID]);
  });

  test("a run without a report is held without one", async () => {
    postMock.mockResolvedValue(
      summaryAnswer({ status: AIRunStatus.Running }) as never,
    );

    renderReader(callbacks());
    await flush();
    await tick(POLL_INTERVAL_MS);

    expect(requestAt(1).data["held"]).toEqual({
      runId: RUN_ID,
      runStatus: AIRunStatus.Running,
    });
  });

  test("an answer keeping a report it does not hold is not drawn, and its next look asks for the run whole", async () => {
    postMock
      .mockResolvedValueOnce(
        summaryAnswer({ status: AIRunStatus.Running }) as never,
      )
      .mockResolvedValueOnce(reportAnswer({ isReportUnchanged: true }) as never)
      .mockResolvedValue(reportAnswer() as never);
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();
    await tick(POLL_INTERVAL_MS);

    expect(handedValues(handed.onStatusChange)).toEqual([AIRunStatus.Running]);

    await tick(POLL_INTERVAL_MS);

    expect(requestAt(2).data).not.toHaveProperty("held");
    expect(lastCall(handed.onStatusChange)).toBe(AIRunStatus.Completed);
    expect(lastCall(handed.onReportSummaryChange)).toBe(TLDR);
  });

  test("a run tried again under its id: held without its old report, and its new report's summary is shown", async () => {
    postMock
      .mockResolvedValueOnce(
        reportAnswer({
          analysisTldr: null,
          reportSummary: REPORT_SUMMARY,
        }) as never,
      )
      .mockResolvedValueOnce(
        summaryAnswer({ status: AIRunStatus.Running }) as never,
      )
      .mockResolvedValue(
        reportAnswer({
          analysisTldr: null,
          reportSummary: "The webhook signer rotated its key.",
        }) as never,
      );
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(lastCall(handed.onStatusChange)).toBe(AIRunStatus.Running);
    expect(lastCall(handed.onReportSummaryChange)).toBeNull();

    await tick(POLL_INTERVAL_MS);

    expect(requestAt(2).data["held"]).toEqual({
      runId: RUN_ID,
      runStatus: AIRunStatus.Running,
    });
    expect(lastCall(handed.onStatusChange)).toBe(AIRunStatus.Completed);
    expect(lastCall(handed.onReportSummaryChange)).toBe(
      "The webhook signer rotated its key.",
    );
  });

  test("a new run's report is handed on, and its arrival, once more", async () => {
    postMock.mockResolvedValueOnce(reportAnswer() as never).mockResolvedValue(
      reportAnswer({
        runId: NEXT_RUN_ID,
        analysisTldr: "The webhook signer rotated its key.",
      }) as never,
    );
    const handed: Callbacks = callbacks();

    renderReader(handed);
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(handedValues(handed.onAnalysisAvailable)).toEqual([
      RUN_ID,
      NEXT_RUN_ID,
    ]);
    expect(lastCall(handed.onReportSummaryChange)).toBe(
      "The webhook signer rotated its key.",
    );
  });
});

describe("InvestigationHeaderReader hands over to the AI card", () => {
  test("reads nothing in a panel whose tab is open, where the card reads, nor outside a kept-mounted panel", async () => {
    render(inPanel(true, readerElement(callbacks())));
    render(readerElement(callbacks()));
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS * 4);

    expect(reads()).toBe(0);
  });

  test("stops when its tab is opened, and draws nothing of an answer that comes after", async () => {
    const late: Deferred<Answer> = createDeferred<Answer>();
    postMock
      .mockResolvedValueOnce(
        summaryAnswer({ status: AIRunStatus.Running }) as never,
      )
      .mockReturnValueOnce(late.promise as never);
    const handed: Callbacks = callbacks();

    const view: ReturnType<typeof render> = renderReader(handed);
    await flush();
    await tick(POLL_INTERVAL_MS);
    expect(reads()).toBe(2);

    view.rerender(inPanel(true, readerElement(handed)));
    await act(async (): Promise<void> => {
      late.resolve(reportAnswer());
      await Promise.resolve();
    });
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS * 4);

    expect(reads()).toBe(2);
    expect(handedValues(handed.onStatusChange)).toEqual([AIRunStatus.Running]);
    expect(handed.onAnalysisAvailable).not.toHaveBeenCalled();
  });

  test("another subject is read afresh, and an answer about the one before is not drawn", async () => {
    const late: Deferred<Answer> = createDeferred<Answer>();
    postMock.mockReturnValueOnce(late.promise as never).mockResolvedValue(
      summaryAnswer({
        status: AIRunStatus.Running,
        runId: NEXT_RUN_ID,
      }) as never,
    );
    const handed: Callbacks = callbacks();

    const view: ReturnType<typeof render> = renderReader(handed);
    view.rerender(
      inPanel(
        false,
        readerElement(handed, { subjectType: "alert", subjectId: ALERT_ID }),
      ),
    );
    await flush();

    expect(requestAt(1).data).toEqual({
      alertId: ALERT_ID.toString(),
      summaryOnly: true,
    });

    await act(async (): Promise<void> => {
      late.resolve(reportAnswer());
      await Promise.resolve();
    });
    await flush();

    expect(handedValues(handed.onStatusChange)).toEqual([AIRunStatus.Running]);
    expect(handed.onAnalysisAvailable).not.toHaveBeenCalled();

    // The alert's run is still followed, as the alert's.
    await tick(POLL_INTERVAL_MS);

    expect(reads()).toBe(3);
    expect(requestAt(2).data).toEqual({
      alertId: ALERT_ID.toString(),
      summaryOnly: true,
      held: { runId: NEXT_RUN_ID, runStatus: AIRunStatus.Running },
    });
  });

  /*
   * With the page's own tabs: the reader sits in "Telemetry & AI" beside the
   * card, which waits for its tab (MountWhenTabOpened).
   */
  function pageTabs(handed: Callbacks): Array<Tab> {
    return [
      {
        name: "Overview & Timeline",
        children: <div data-testid="overview" />,
      },
      {
        name: "Telemetry & AI",
        children: (
          <div className="space-y-6">
            {readerElement(handed)}
            <MountWhenTabOpened>
              <div data-testid="ai-card" />
            </MountWhenTabOpened>
          </div>
        ),
      },
    ];
  }

  test("in the page's tabs: reads while another tab is shown, and stops once its tab is opened and the card drawn", async () => {
    postMock.mockResolvedValue(
      summaryAnswer({ status: AIRunStatus.Running }) as never,
    );
    const handed: Callbacks = callbacks();

    render(
      <Tabs
        label="Incident sections"
        keepPanelsMounted={true}
        urlParamKey={false}
        tabs={pageTabs(handed)}
        onTabChange={() => {}}
      />,
    );
    await flush();

    expect(reads()).toBe(1);
    expect(screen.queryByTestId("ai-card")).toBeNull();

    await tick(POLL_INTERVAL_MS);
    expect(reads()).toBe(2);

    fireEvent.click(screen.getByRole("tab", { name: "Telemetry & AI" }));
    await flush();

    expect(screen.getByTestId("ai-card")).toBeInTheDocument();

    // Back on the overview, the card stays, and reads for the header.
    fireEvent.click(screen.getByRole("tab", { name: "Overview & Timeline" }));
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS * 4);

    expect(reads()).toBe(2);
  });

  test("a page opened on its tab draws the card at once, and the reader reads nothing", async () => {
    const handed: Callbacks = callbacks();

    render(
      <Tabs
        label="Incident sections"
        keepPanelsMounted={true}
        urlParamKey={false}
        initialTabName="Telemetry & AI"
        tabs={pageTabs(handed)}
        onTabChange={() => {}}
      />,
    );
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS * 4);

    expect(screen.getByTestId("ai-card")).toBeInTheDocument();
    expect(reads()).toBe(0);
    expect(handed.onStatusChange).not.toHaveBeenCalled();
  });
});
