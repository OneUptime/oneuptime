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
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * InvestigationPanel joins three independently changing pieces of state: the
 * live AIRun, the report posted just after completion, and the persisted
 * recommendation that authorizes a code-fix action. These tests drive real
 * React effects and timers so completion, navigation, and request races stay
 * covered rather than testing only static snapshots.
 */

const postMock: MockFunction = getJestMockFunction();
const getFriendlyMessageMock: MockFunction = getJestMockFunction();
const getCommonHeadersMock: MockFunction = getJestMockFunction();
const markdownViewerMock: MockFunction = getJestMockFunction();
const activityFeedMock: MockFunction = getJestMockFunction();
const widgetRendererMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>) => {
        return postMock(...args);
      },
      getFriendlyMessage: (...args: Array<unknown>) => {
        return getFriendlyMessageMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: (...args: Array<unknown>) => {
        return getCommonHeadersMock(...args);
      },
    },
  };
});

/*
 * Record MarkdownViewer's props so safeMode remains an asserted part of the
 * contract even when the Common Jest config replaces its markdown renderer.
 * The recorded `inlineReferences` are the panel's own chip/link renderers, so
 * tests can call them and render what they return.
 */
jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: MarkdownViewerProps): React.ReactElement => {
      markdownViewerMock(props);
      return React.createElement(
        "div",
        { "data-testid": "investigation-markdown" },
        props.text,
      );
    },
  };
});

/*
 * The feed owns "how many steps will this draw?", because several event
 * types only close a step an earlier event opened. The panel and its run
 * details ask it instead of counting raw events, so the mock has to answer
 * too. countActivityStepsMock lets a test make events and steps disagree —
 * the case that used to frame an empty box — and hasRenderableActivityMock
 * follows it by default, exactly as the real predicate does, so the two
 * exports can never contradict each other unless a test says so.
 */
const hasRenderableActivityMock: MockFunction = getJestMockFunction();
const countActivityStepsMock: MockFunction = getJestMockFunction();

// Evidence rows render through the chat widgets; their output is not under test.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/Widgets/WidgetRenderer",
  () => {
    return {
      __esModule: true,
      default: (props: { widgets: Array<JSONObject> }): React.ReactElement => {
        widgetRendererMock(props);
        return React.createElement("div", { "data-testid": "evidence-widget" });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/ChatActivityFeed",
  () => {
    /*
     * The feed also owns the one reading of what the run's kubectl calls
     * did (and which tools are cluster tools). Those are pure functions
     * over the events, so the real ones are kept: mocking them would only
     * restate their logic.
     */
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/ChatActivityFeed",
    ) as Record<string, unknown>;
    return {
      __esModule: true,
      CLUSTER_TOOL_NAMES: actual["CLUSTER_TOOL_NAMES"],
      isClusterToolName: actual["isClusterToolName"],
      summarizeKubectlActivity: actual["summarizeKubectlActivity"],
      default: (props: ActivityFeedProps): React.ReactElement => {
        activityFeedMock(props);
        return React.createElement("div", {
          "data-testid": "investigation-activity",
        });
      },
      hasRenderableActivity: (events: Array<AIRunEvent>): boolean => {
        return hasRenderableActivityMock(events) as boolean;
      },
      countActivitySteps: (events: Array<AIRunEvent>): number => {
        return countActivityStepsMock(events) as number;
      },
    };
  },
);

/*
 * The card's second step, Remediation, reads and polls on its own (its
 * suites are RemediationSuggestionCard*.test.tsx and RemediationCodeFix):
 * here it is the slot the panel fills, and what the panel tells it.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AutoRemediation/RemediationStep",
  () => {
    return jest.requireActual("./RemediationStepStub");
  },
);

import InvestigationPanel, {
  AI_CARD_DESCRIPTION,
  InvestigationConversationSlot,
  InvestigationSubjectType,
  VERDICT_QUESTION,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AI/InvestigationPanel";
import type { ComponentProps as RemediationStepProps } from "../../../../App/FeatureSet/Dashboard/src/Components/AutoRemediation/RemediationStep";
import { AI_INVESTIGATION_OPEN_REPORT_EVENT } from "../../../../App/FeatureSet/Dashboard/src/Components/AI/AIInvestigationStatus";
import {
  lastRemediationStepProps,
  resetRemediationStepStub,
} from "./RemediationStepStub";
import AIRunEvent from "../../../Models/DatabaseModels/AIRunEvent";
import Project from "../../../Models/DatabaseModels/Project";
import ProjectUtil from "../../../UI/Utils/Project";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import AIRunCodeFixRecommendation from "../../../Types/AI/AIRunCodeFixRecommendation";
import AIRunEventType from "../../../Types/AI/AIRunEventType";
import AIRunHumanVerdict from "../../../Types/AI/AIRunHumanVerdict";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import { HeldPermissions } from "../../../Types/HeldPermissions";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import OneUptimeDate from "../../../Types/Date";
import Permission, { UserPermission } from "../../../Types/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import { PrivateRecordScopeContext } from "../../../UI/Utils/PrivateRecordScope";
import { keepProjectPermissionsInTab } from "../../Helpers/TabProjectPermissions";
import { goTo, PROJECT_ID } from "./SideMenuHarness";
import type { ActivityFeedRun } from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/ActivityFeedRun";
import type { MarkdownInlineReferenceRenderers } from "../../../UI/Components/Markdown.tsx/InlineReferences";

interface MarkdownViewerProps {
  text: string;
  safeMode?: boolean | undefined;
  inlineReferences?: MarkdownInlineReferenceRenderers | undefined;
}

interface ActivityFeedProps {
  events: Array<AIRunEvent>;
  title?: string | undefined;
  showLiveIndicator?: boolean | undefined;
  maxVisibleSteps?: number | undefined;
  hideChrome?: boolean | undefined;
  run?: ActivityFeedRun | undefined;
  showStepTimes?: boolean | undefined;
}

interface InvestigationPayloadOptions {
  status: AIRunStatus;
  runId?: string | undefined;
  events?: JSONArray | undefined;
  analysisMarkdown?: string | null | undefined;
  analysisTldr?: string | null | undefined;
  isAnalysisPending?: boolean | undefined;
  errorMessage?: string | null | undefined;
  toolCallCount?: number | undefined;
  totalTokens?: number | undefined;
  humanVerdict?: string | null | undefined;
  codeFixRecommendation?: AIRunCodeFixRecommendation | undefined;
  completedAt?: string | undefined;
  evidence?: JSONArray | undefined;
  references?: JSONArray | undefined;
}

interface ApiResponse {
  data: JSONObject;
}

interface PostRequest {
  url: { toString: () => string };
  data: JSONObject;
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
}

const POLL_INTERVAL_MS: number = 2500;
const SETTLED_POLL_INTERVAL_MS: number = 30_000;
const RECOMMENDATION_SETTLEMENT_MAX_AGE_MS: number = 3 * 60 * 1000;
const MAX_RECOMMENDATION_POLL_RESPONSES: number = Math.ceil(
  RECOMMENDATION_SETTLEMENT_MAX_AGE_MS / POLL_INTERVAL_MS,
);
const COMPLETED_AT: string = "2026-08-07T12:00:00.000Z";
const OLD_COMPLETED_AT: string = "2026-08-07T11:56:59.000Z";
const RUN_ID: string = "11111111-1111-4111-8111-111111111111";
const NEXT_RUN_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const INCIDENT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const ALERT_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");
const EVENT_ID: string = "55555555-5555-4555-8555-555555555555";
const ANALYSIS: string =
  "## Root cause\n\nThe database connection pool was exhausted.";
const TLDR: string =
  "Checkout is returning 500s because the database connection pool is exhausted.";

const activityEvent: JSONObject = {
  _id: EVENT_ID,
  sequence: 1,
  eventType: AIRunEventType.ToolCallStarted,
  toolName: "search_logs",
  createdAt: new Date("2026-08-07T10:00:00.000Z"),
};

function investigationPayload(
  options: InvestigationPayloadOptions,
): JSONObject {
  const run: JSONObject = {
    _id: options.runId || RUN_ID,
    status: options.status,
    errorMessage: options.errorMessage ?? null,
    toolCallCount: options.toolCallCount ?? 0,
    totalTokens: options.totalTokens ?? 0,
    humanVerdict: options.humanVerdict ?? null,
  };

  if (options.codeFixRecommendation !== undefined) {
    run["codeFixRecommendation"] = options.codeFixRecommendation;
  }

  if (options.completedAt !== undefined) {
    run["completedAt"] = options.completedAt;
  }

  const payload: JSONObject = {
    run,
    events: options.events || [],
    analysisMarkdown: options.analysisMarkdown ?? null,
    analysisTldr: options.analysisTldr ?? null,
    isAnalysisPending: options.isAnalysisPending === true,
  };

  /*
   * Older API replicas omit these keys entirely, so they are only present
   * when a test asks for them.
   */
  if (options.evidence !== undefined) {
    payload["evidence"] = options.evidence;
  }

  if (options.references !== undefined) {
    payload["references"] = options.references;
  }

  return payload;
}

function successfulResponse(payload: JSONObject): ApiResponse {
  return { data: payload };
}

function noInvestigationResponse(): ApiResponse {
  return {
    data: {
      run: null,
      events: [],
      analysisMarkdown: null,
      analysisTldr: null,
      isAnalysisPending: false,
    },
  };
}

function completedResponse(
  overrides: Partial<InvestigationPayloadOptions> = {},
): ApiResponse {
  return successfulResponse(
    investigationPayload({
      status: AIRunStatus.Completed,
      analysisMarkdown: ANALYSIS,
      events: [activityEvent],
      toolCallCount: 2,
      totalTokens: 1234,
      codeFixRecommendation: AIRunCodeFixRecommendation.Recommended,
      completedAt: COMPLETED_AT,
      ...overrides,
    }),
  );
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

function renderPanel(data?: {
  subjectType?: InvestigationSubjectType | undefined;
  subjectId?: ObjectID | undefined;
  onAnalysisAvailable?: ((runId: string) => void) | undefined;
  onStatusChange?: ((status: AIRunStatus | null) => void) | undefined;
  onReportSummaryChange?: ((summary: string | null) => void) | undefined;
  onVerdictChange?: ((verdict: AIRunHumanVerdict | null) => void) | undefined;
  isRecordResolved?: boolean | undefined;
}): ReturnType<typeof render> {
  return render(
    <InvestigationPanel
      subjectType={data?.subjectType || "incident"}
      subjectId={data?.subjectId || INCIDENT_ID}
      onAnalysisAvailable={data?.onAnalysisAvailable}
      onStatusChange={data?.onStatusChange}
      onReportSummaryChange={data?.onReportSummaryChange}
      onVerdictChange={data?.onVerdictChange}
      isRecordResolved={data?.isRecordResolved}
    />,
  );
}

/*
 * A finished investigation folds to its summary (block 43): its report, its
 * working and the verdict are under "Show full report". This suite reads
 * them, as a reader who opens the report does: once the requests settle, a
 * folded report is opened. The fold itself is pinned with this off
 * ("InvestigationPanel folds a finished investigation").
 */
let isReaderOpeningTheReport: boolean = true;

function reportToggle(): HTMLElement | null {
  return screen.queryByTestId("investigation-report-toggle");
}

function showFullReport(): void {
  const toggle: HTMLElement | null = reportToggle();

  if (toggle && toggle.getAttribute("aria-expanded") === "false") {
    fireEvent.click(toggle);
  }
}

/* Let the awaits inside fetchData and the following React effects settle. */
async function flush(): Promise<void> {
  await act(async (): Promise<void> => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });

  if (isReaderOpeningTheReport) {
    showFullReport();
  }
}

async function tick(milliseconds: number): Promise<void> {
  await act(async (): Promise<void> => {
    jest.advanceTimersByTime(milliseconds);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });

  if (isReaderOpeningTheReport) {
    showFullReport();
  }
}

async function advanceFastPolls(count: number = 1): Promise<void> {
  for (let index: number = 0; index < count; index++) {
    await tick(POLL_INTERVAL_MS);
  }
}

async function resolveDeferred<T>(
  deferred: Deferred<T>,
  value: T,
): Promise<void> {
  await act(async (): Promise<void> => {
    deferred.resolve(value);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });

  if (isReaderOpeningTheReport) {
    showFullReport();
  }
}

function postRequestAt(index: number): PostRequest {
  return postMock.mock.calls[index]![0] as PostRequest;
}

function requestPath(index: number): string {
  return postRequestAt(index).url.toString();
}

/*
 * Whether the panel tells its Remediation step that the investigation on
 * screen recommends a fix in the code: the step then reads what came of it
 * and offers to open the pull request. "Open Fix PR from this analysis" was
 * the investigation's own button.
 */
function isCodeFixHandedOn(): boolean {
  return Boolean(lastRemediationStepProps().codeFix?.isRecommended);
}

function lastActivityProps(): ActivityFeedProps {
  const calls: Array<Array<ActivityFeedProps>> = activityFeedMock.mock
    .calls as Array<Array<ActivityFeedProps>>;
  return calls[calls.length - 1]![0]!;
}

/*
 * A completed run ends with one collapsed section holding its evidence, its
 * activity and what it cost. Its body stays mounted while collapsed, so the
 * role queries below (which skip hidden content) only find what a reader
 * could actually reach; tests open the section before reaching inside it.
 */
function runDetails(): HTMLElement {
  return screen.getByTestId("investigation-details");
}

function detailsToggle(): HTMLElement {
  return screen.getByTestId("investigation-details-toggle");
}

function detailsBody(): HTMLElement {
  const bodyId: string | null = detailsToggle().getAttribute("aria-controls");
  expect(bodyId).toBeTruthy();
  return document.getElementById(bodyId!)!;
}

function openDetails(): void {
  expect(detailsToggle()).toHaveAttribute("aria-expanded", "false");
  fireEvent.click(detailsToggle());
  expect(detailsToggle()).toHaveAttribute("aria-expanded", "true");
}

function detailsTab(name: RegExp): HTMLElement {
  return within(
    screen.getByRole("tablist", { name: "Investigation details" }),
  ).getByRole("tab", { name });
}

function evidenceList(): HTMLElement {
  return screen.getByRole("list", { name: "Evidence checked" });
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(new Date(COMPLETED_AT));
  /*
   * The card spreads each look by up to 10% either way, so the cards of
   * many tabs do not ask in step (InvestigationPolling). Pinned at the
   * middle, every look comes exactly on its interval, as these tests count.
   */
  jest.spyOn(Math, "random").mockReturnValue(0.5);
  getCommonHeadersMock.mockReturnValue({});
  /*
   * Default to the real component's behaviour for the ordinary event shapes
   * these tests use: every step-opening event draws a step, and there is
   * activity to render exactly when at least one step is drawn.
   */
  countActivityStepsMock.mockImplementation(
    (events: Array<AIRunEvent>): number => {
      return events.length;
    },
  );
  hasRenderableActivityMock.mockImplementation(
    (events: Array<AIRunEvent>): boolean => {
      return (countActivityStepsMock(events) as number) > 0;
    },
  );
  getFriendlyMessageMock.mockImplementation((error: unknown): string => {
    if (
      typeof error === "object" &&
      error !== null &&
      "message" in error &&
      typeof (error as { message?: unknown }).message === "string"
    ) {
      return (error as { message: string }).message;
    }

    return "Request failed";
  });
});

afterEach(() => {
  cleanup();
  jest.clearAllTimers();
  jest.useRealTimers();
  (Math.random as unknown as jest.Mock).mockRestore();
  postMock.mockReset();
  getFriendlyMessageMock.mockReset();
  getCommonHeadersMock.mockReset();
  markdownViewerMock.mockReset();
  activityFeedMock.mockReset();
  hasRenderableActivityMock.mockReset();
  countActivityStepsMock.mockReset();
  widgetRendererMock.mockReset();
  resetRemediationStepStub();
  isReaderOpeningTheReport = true;
});

describe("InvestigationPanel report lifecycle", () => {
  test("explains a missing run and briefly checks whether one appears", async () => {
    postMock.mockResolvedValue(noInvestigationResponse() as never);

    renderPanel();
    await flush();

    expect(
      screen.getByText("No investigation has been recorded"),
    ).toBeVisible();
    expect(jest.getTimerCount()).toBe(1);

    await advanceFastPolls(4);
    expect(postMock).toHaveBeenCalledTimes(5);
    expect(jest.getTimerCount()).toBe(1);
  });

  test("shows live activity and requests the incident endpoint", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Running,
          events: [activityEvent],
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    expect(screen.getByText("Investigating…")).toBeInTheDocument();
    expect(screen.getByTestId("investigation-activity")).toBeInTheDocument();
    expect(lastActivityProps().events).toHaveLength(1);
    /*
     * The panel frames the feed itself, so the feed drops its own bubble and
     * heading — the "Investigating…" wording must appear exactly once.
     */
    expect(lastActivityProps().hideChrome).toBe(true);
    expect(screen.getAllByText("Investigating…")).toHaveLength(1);
    expect(
      document.querySelector('[class~="motion-safe:animate-ping"]'),
    ).not.toBeNull();

    const request: PostRequest = postRequestAt(0);
    expect(request.url.toString()).toContain("/ai-investigation/incident");
    expect(request.data).toEqual({ incidentId: INCIDENT_ID.toString() });
    expect(getCommonHeadersMock).toHaveBeenCalledTimes(1);
  });

  test("renders the completed report safely and folds its activity into a collapsed section", async () => {
    const onAnalysisAvailable: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(completedResponse() as never);

    renderPanel({ onAnalysisAvailable });
    await flush();

    expect(screen.getByText("Completed")).toBeInTheDocument();
    expect(screen.getByLabelText("Investigation report")).toBeInTheDocument();
    expect(screen.getByTestId("investigation-markdown")).toHaveTextContent(
      "The database connection pool was exhausted.",
    );
    /*
     * The report renders section by section: the "## Root cause" heading
     * becomes the section's own title and its body goes through the safe
     * viewer together with the panel's inline reference renderers.
     */
    expect(markdownViewerMock).toHaveBeenCalledWith({
      text: "The database connection pool was exhausted.",
      safeMode: true,
      inlineReferences: expect.objectContaining({
        renderCitation: expect.any(Function),
        renderEventReference: expect.any(Function),
      }),
    });
    /*
     * Sections sit directly under the card's title, so their headings are
     * h3s, like the Summary's.
     */
    expect(
      screen.getByRole("heading", { level: 3, name: "Root cause" }),
    ).toBeInTheDocument();
    /*
     * This report carries no evidence, so the section is only the activity
     * and is named for it. It starts collapsed: the report is the answer.
     */
    expect(detailsToggle()).toHaveTextContent("Investigation activity");
    expect(detailsToggle()).toHaveAttribute("aria-expanded", "false");
    expect(detailsBody()).not.toBeVisible();
    expect(lastActivityProps()).toEqual(
      expect.objectContaining({
        hideChrome: true,
        showLiveIndicator: false,
      }),
    );

    const usage: HTMLElement = screen.getByLabelText("Investigation usage");
    expect(usage).toBeVisible();
    expect(usage).toHaveTextContent("2 telemetry queries");
    expect(usage).toHaveTextContent(
      "Read-only — nothing in your systems was changed",
    );
    expect(screen.getByLabelText("Model and tokens")).toHaveTextContent(
      "1,234 tokens",
    );
    expect(isCodeFixHandedOn()).toBe(true);
    expect(screen.getByRole("button", { name: "Confirmed" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Rejected" })).toBeEnabled();
    expect(onAnalysisAvailable).toHaveBeenCalledTimes(1);
    expect(jest.getTimerCount()).toBe(1);
  });

  test("keeps polling across Completed until the same run report appears", async () => {
    const onAnalysisAvailable: MockFunction = getJestMockFunction();
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: true,
        }) as never,
      )
      .mockResolvedValueOnce(
        completedResponse({
          analysisMarkdown: ANALYSIS,
          isAnalysisPending: false,
        }) as never,
      );

    renderPanel({ onAnalysisAvailable });
    await flush();

    expect(screen.getByText("Preparing report…")).toBeVisible();
    expect(screen.getByText("Preparing the final report")).toBeVisible();
    expect(screen.queryByTestId("investigation-markdown")).toBeNull();
    // The steps can already be checked while the report is being written.
    expect(detailsToggle()).toHaveTextContent("Investigation activity");
    expect(onAnalysisAvailable).not.toHaveBeenCalled();

    /* Status, run id, events and recommendation remain identical. */
    await tick(POLL_INTERVAL_MS);

    expect(screen.getByText("Completed")).toBeVisible();
    expect(screen.getByTestId("investigation-markdown")).toHaveTextContent(
      "The database connection pool was exhausted.",
    );
    expect(postMock).toHaveBeenCalledTimes(2);
    expect(onAnalysisAvailable).toHaveBeenCalledTimes(1);

    await tick(POLL_INTERVAL_MS * 4);
    expect(postMock).toHaveBeenCalledTimes(2);
  });

  test("does not overlap a slow active-run poll", async () => {
    const slowPoll: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(
        successfulResponse(
          investigationPayload({ status: AIRunStatus.Running }),
        ) as never,
      )
      .mockReturnValueOnce(slowPoll.promise as never)
      .mockResolvedValue(completedResponse() as never);

    const view: ReturnType<typeof render> = renderPanel();
    await flush();
    await tick(POLL_INTERVAL_MS);

    expect(postMock).toHaveBeenCalledTimes(2);
    expect(screen.getByText("Investigating…")).toBeVisible();

    view.rerender(
      <InvestigationPanel
        subjectType="incident"
        subjectId={new ObjectID(INCIDENT_ID.toString())}
      />,
    );
    await flush();
    await tick(POLL_INTERVAL_MS * 3);
    expect(postMock).toHaveBeenCalledTimes(2);

    await resolveDeferred(slowPoll, completedResponse());
    expect(screen.getByText("Completed")).toBeVisible();
    expect(postMock).toHaveBeenCalledTimes(2);
  });

  test("ignores a previous subject response after route navigation", async () => {
    const previousSubject: Deferred<ApiResponse> =
      createDeferred<ApiResponse>();
    const statuses: Array<AIRunStatus | null> = [];
    postMock
      .mockReturnValueOnce(previousSubject.promise as never)
      .mockResolvedValueOnce(completedResponse() as never);

    const view: ReturnType<typeof render> = renderPanel({
      onStatusChange: (status: AIRunStatus | null): void => {
        statuses.push(status);
      },
    });
    await flush();

    view.rerender(
      <InvestigationPanel
        subjectType="alert"
        subjectId={ALERT_ID}
        onStatusChange={(status: AIRunStatus | null): void => {
          statuses.push(status);
        }}
      />,
    );
    await flush();

    expect(screen.getByText("Completed")).toBeVisible();
    expect(postRequestAt(1).data).toEqual({ alertId: ALERT_ID.toString() });

    await resolveDeferred(
      previousSubject,
      successfulResponse(investigationPayload({ status: AIRunStatus.Running })),
    );

    expect(screen.getByText("Completed")).toBeVisible();
    expect(screen.queryByText("Investigating…")).toBeNull();
    expect(statuses[statuses.length - 1]).toBe(AIRunStatus.Completed);
  });

  test("does not notify a new subject with the previous report", async () => {
    const nextSubject: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    const onAnalysisAvailable: MockFunction = getJestMockFunction();
    const nextAnalysis: string =
      "## Alert root cause\n\nThe upstream dependency rejected requests.";
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockReturnValueOnce(nextSubject.promise as never);

    const view: ReturnType<typeof render> = renderPanel({
      onAnalysisAvailable,
    });
    await flush();
    expect(onAnalysisAvailable).toHaveBeenCalledTimes(1);
    onAnalysisAvailable.mockClear();

    view.rerender(
      <InvestigationPanel
        subjectType="alert"
        subjectId={ALERT_ID}
        onAnalysisAvailable={onAnalysisAvailable}
      />,
    );
    await flush();

    expect(screen.getByText("Checking investigation status…")).toBeVisible();
    expect(screen.queryByTestId("investigation-markdown")).toBeNull();
    expect(onAnalysisAvailable).not.toHaveBeenCalled();

    await resolveDeferred(
      nextSubject,
      completedResponse({ runId: NEXT_RUN_ID, analysisMarkdown: nextAnalysis }),
    );

    expect(screen.getByTestId("investigation-markdown")).toHaveTextContent(
      "The upstream dependency rejected requests.",
    );
    expect(onAnalysisAvailable).toHaveBeenCalledTimes(1);
  });

  test("shows the no-report outcome, hands no fix in the code on and offers no rating", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        analysisMarkdown: null,
        isAnalysisPending: false,
        events: [],
        toolCallCount: 0,
        totalTokens: 0,
      }) as never,
    );

    renderPanel();
    await flush();

    expect(screen.getByText("No report")).toBeVisible();
    expect(
      screen.getByText("No investigation report was published."),
    ).toBeVisible();
    /*
     * No steps were recorded, so the notice does not point at an activity
     * section that is not there, and there is nothing to expand: the run's
     * usage is all that is left to say.
     */
    expect(
      screen.getByText("The run finished without a final analysis."),
    ).toBeVisible();
    expect(screen.queryByText(/Investigation activity/)).toBeNull();
    expect(screen.queryByTestId("investigation-details-toggle")).toBeNull();
    expect(screen.getByLabelText("Investigation usage")).toHaveTextContent(
      "0 telemetry queries",
    );
    // The pull request is written from the report: none, so none is offered.
    expect(isCodeFixHandedOn()).toBe(false);
    // There is no report to judge, so the rating row is left out entirely.
    expect(screen.queryByText("Was this analysis correct?")).toBeNull();
    expect(screen.queryByRole("button", { name: "Confirmed" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Rejected" })).toBeNull();
  });

  test("shows a terminal failure without completed actions", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Error,
          errorMessage: "The model provider timed out.",
          events: [activityEvent],
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    expect(screen.getByText("Did not finish")).toBeVisible();
    expect(
      screen.getByText("The investigation stopped before it could report."),
    ).toBeVisible();
    /*
     * What happened, in words to act on (issue #6438); the provider's own
     * error waits under Details.
     */
    expect(screen.getByTestId("investigation-error-cause")).toHaveTextContent(
      "The LLM provider did not answer in time.",
    );
    expect(screen.getByText("The model provider timed out.")).not.toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(screen.getByText("The model provider timed out.")).toBeVisible();
    expect(
      screen.getByText("What the investigation got through"),
    ).toBeVisible();
    expect(lastActivityProps()).toEqual(
      expect.objectContaining({
        hideChrome: true,
        showLiveIndicator: false,
      }),
    );
    expect(isCodeFixHandedOn()).toBe(false);
    expect(screen.queryByText("Was this analysis correct?")).toBeNull();
  });

  test("uses the alert endpoint and alert id", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({ status: AIRunStatus.Running }),
      ) as never,
    );

    renderPanel({ subjectType: "alert", subjectId: ALERT_ID });
    await flush();

    expect(requestPath(0)).toContain("/ai-investigation/alert");
    expect(postRequestAt(0).data).toEqual({ alertId: ALERT_ID.toString() });
  });
});

/*
 * Every state of the card has to stand on its own: a responder can land on it
 * while the run is queued, live, failed, or finished. These tests pin the
 * framing and the plain-language explanation each state owes the reader.
 */
describe("InvestigationPanel card states", () => {
  test("frames the live run and says what it is doing and that it cannot change anything", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Running,
          events: [activityEvent],
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    const live: HTMLElement = screen.getByLabelText("Live investigation");
    expect(live).toHaveTextContent("OneUptime AI is investigating");
    expect(live).toHaveTextContent("Read-only — nothing is changed");
    expect(live).toContainElement(screen.getByTestId("investigation-activity"));
  });

  /*
   * An incident's follow-up check (issue #4787) replaces the report the
   * responder was reading with a live run: its heading says why, while its
   * first activity line says which alert made it check again.
   */
  test("heads a follow-up check's live run 'checking again'", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Running,
          events: [
            {
              _id: EVENT_ID,
              sequence: 1,
              eventType: AIRunEventType.ProgressLog,
              resultSummary: {
                message:
                  "Checking again: alert #12 opened on host web-1 after the first analysis",
                severity: "Info",
                followUpCheck: {
                  alertNumber: 12,
                  resourceKind: "Host",
                  resourceName: "web-1",
                  minutesAfterIncident: 2,
                },
              },
              createdAt: new Date("2026-08-07T10:00:00.000Z"),
            },
            { ...activityEvent, _id: undefined, sequence: 2 },
          ],
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    const live: HTMLElement = screen.getByLabelText("Live investigation");
    expect(within(live).getByRole("heading", { level: 3 })).toHaveTextContent(
      "OneUptime AI is checking again",
    );
    expect(live).not.toHaveTextContent("OneUptime AI is investigating");
    expect(live).toHaveTextContent("Read-only — nothing is changed");
  });

  test("explains the wait while the run is only queued", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({ status: AIRunStatus.Queued }),
      ) as never,
    );

    renderPanel();
    await flush();

    expect(screen.getByLabelText("Live investigation")).toHaveTextContent(
      "Waiting for a worker to pick this up",
    );
    expect(screen.getByText("Starting investigation…")).toBeVisible();
  });

  test("puts a copy control and a verify-first note on the report", async () => {
    postMock.mockResolvedValue(completedResponse() as never);

    renderPanel();
    await flush();

    const report: HTMLElement = screen.getByLabelText("Investigation report");
    expect(report).toHaveTextContent(
      "AI-generated first pass — verify before acting.",
    );
    expect(report).toContainElement(
      screen.getByRole("button", { name: "Copy report" }),
    );
  });

  /*
   * A queued run carries a stats object whose counts are all zero, so an
   * ungated strip would tell the reader the AI ran zero queries and changed
   * nothing — a past-tense report on work that has not started, directly
   * under "waiting for a worker".
   */
  test.each([AIRunStatus.Running, AIRunStatus.Queued])(
    "shows no usage strip while a %s run has not produced anything yet",
    async (status: AIRunStatus) => {
      postMock.mockResolvedValue(
        successfulResponse(
          investigationPayload({
            status,
            toolCallCount: 0,
            totalTokens: 0,
          }),
        ) as never,
      );

      renderPanel();
      await flush();

      expect(screen.queryByLabelText("Investigation usage")).toBeNull();
      expect(
        screen.queryByText(/nothing in your systems was changed/),
      ).toBeNull();
    },
  );

  /*
   * A failed run has no report and no collapsed details, so what it ran and
   * the read-only guarantee close its own activity frame instead — a reader
   * deciding whether a half-finished run touched anything finds the answer
   * right under the steps it took.
   */
  test("ends a failed run's activity with what it ran and that it changed nothing", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Error,
          errorMessage: "The model provider timed out.",
          events: [activityEvent],
          toolCallCount: 3,
          totalTokens: 900,
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    const activity: HTMLElement = screen.getByRole("region", {
      name: "Investigation activity",
    });
    const usage: HTMLElement = within(activity).getByRole("list", {
      name: "Investigation usage",
    });
    expect(activity.lastElementChild).toBe(usage);
    expect(usage).toBeVisible();
    expect(usage).toHaveTextContent("3 telemetry queries");
    expect(usage).toHaveTextContent("900 tokens");
    expect(usage).toHaveTextContent(
      "Read-only — nothing in your systems was changed",
    );
    expect(screen.queryByTestId("investigation-details")).toBeNull();
    expect(screen.getAllByLabelText("Investigation usage")).toHaveLength(1);
  });

  /*
   * Events and rendered steps are not the same thing: RunFailed and the
   * completion halves of tool/LLM calls only close a step an earlier event
   * opened. A run whose RunStarted failed to persist and then failed outright
   * carries one event and draws nothing, and counting raw events would frame
   * an empty panel instead of saying what happened.
   */
  test("explains an empty trail instead of framing a blank panel", async () => {
    countActivityStepsMock.mockReturnValue(0);
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Error,
          errorMessage: "The provider timed out.",
          events: [activityEvent],
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    expect(screen.queryByTestId("investigation-activity")).toBeNull();
    expect(
      screen.getByText("No investigation steps were recorded."),
    ).toBeVisible();
  });

  /*
   * The same event/step mismatch on a completed run: with no evidence and no
   * step to draw, a collapsed section would open onto nothing. The run's
   * usage is all there is, so it stands alone — tokens included, since there
   * is no body to hold them.
   */
  test("offers nothing to expand when a completed run has no evidence and no step would render", async () => {
    countActivityStepsMock.mockReturnValue(0);
    postMock.mockResolvedValue(completedResponse() as never);

    renderPanel();
    await flush();

    expect(screen.getByLabelText("Investigation report")).toBeInTheDocument();
    expect(screen.queryByText("Investigation activity")).toBeNull();
    expect(screen.queryByTestId("investigation-details-toggle")).toBeNull();
    expect(screen.queryByTestId("investigation-activity")).toBeNull();

    const usage: HTMLElement = screen.getByLabelText("Investigation usage");
    expect(usage).toBeVisible();
    expect(usage).toHaveTextContent("2 telemetry queries");
    expect(usage).toHaveTextContent("1,234 tokens");
    expect(usage).not.toHaveTextContent("step");
  });

  test("reports a single query and step without pluralising them", async () => {
    postMock.mockResolvedValue(
      completedResponse({ toolCallCount: 1, totalTokens: 0 }) as never,
    );

    renderPanel();
    await flush();

    const usage: HTMLElement = screen.getByLabelText("Investigation usage");
    expect(usage).toHaveTextContent("1 telemetry query");
    expect(usage).not.toHaveTextContent("queries");
    expect(usage).toHaveTextContent("1 step");
    expect(usage).not.toHaveTextContent("steps");
    expect(usage).not.toHaveTextContent("tokens");
  });

  /*
   * The no-report notice used to send every reader to "the activity below",
   * even when no step had been recorded and there was nothing below to read.
   */
  test("points the no-report notice at the activity only when there is some", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        analysisMarkdown: null,
        isAnalysisPending: false,
      }) as never,
    );

    renderPanel();
    await flush();

    expect(
      screen.getByText(
        "The run finished without a final analysis. Its steps are under Investigation activity below.",
      ),
    ).toBeVisible();

    /*
     * Evidence only exists beside a report, so the section is the activity
     * alone: named for it, and without tabs once opened.
     */
    expect(detailsToggle()).toHaveTextContent("Investigation activity");
    expect(detailsToggle()).not.toHaveTextContent("Evidence");
    expect(screen.getByLabelText("Investigation usage")).toHaveTextContent(
      "2 telemetry queries",
    );

    openDetails();

    expect(screen.queryByRole("tablist")).toBeNull();
    expect(screen.queryByRole("tabpanel")).toBeNull();
    expect(screen.queryByLabelText("Evidence checked")).toBeNull();
    expect(screen.getByTestId("investigation-activity")).toBeVisible();
  });
});

/*
 * The TL;DR is the first thing on the card, and it is AI prose about the
 * report below it. So it must never appear without that report, must never be
 * rendered as markdown, and must be dropped the instant the panel changes
 * subject — a summary of the previous incident is worse than no summary.
 */
describe("InvestigationPanel TL;DR", () => {
  function markdownTexts(): Array<string> {
    return (
      markdownViewerMock.mock.calls as Array<Array<MarkdownViewerProps>>
    ).map((call: Array<MarkdownViewerProps>): string => {
      return call[0]!.text;
    });
  }

  test("leads the completed card with the AI summary, as plain text above the report", async () => {
    postMock.mockResolvedValue(
      completedResponse({ analysisTldr: TLDR }) as never,
    );

    renderPanel();
    await flush();

    /*
     * The summary is the card's first section, under the same kind of
     * heading as the rest, and the TL;DR is its lead line. There is no
     * "TL;DR" chip any more: the larger type says it is the answer.
     */
    const summary: HTMLElement = screen.getByLabelText("Investigation summary");
    expect(
      within(summary).getByRole("heading", { level: 3, name: "Summary" }),
    ).toBeInTheDocument();
    expect(summary).not.toHaveTextContent("TL;DR");
    const lead: HTMLElement = within(summary).getByText(TLDR);
    expect(lead.tagName).toBe("P");
    expect(lead).toHaveClass("text-base", "font-semibold");

    // The summary is never routed through the markdown renderer.
    expect(markdownTexts().length).toBeGreaterThan(0);
    expect(
      markdownTexts().some((text: string): boolean => {
        return text.includes(TLDR);
      }),
    ).toBe(false);

    // It sits above the report it summarizes.
    const report: HTMLElement = screen.getByLabelText("Investigation report");
    expect(
      summary.compareDocumentPosition(report) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("omits the block for a run that has no stored summary", async () => {
    postMock.mockResolvedValue(completedResponse() as never);

    renderPanel();
    await flush();

    expect(screen.getByLabelText("Investigation report")).toBeInTheDocument();
    expect(screen.queryByLabelText("Investigation summary")).toBeNull();
    expect(screen.queryByText("TL;DR")).toBeNull();
  });

  test("omits a blank summary rather than rendering an empty banner", async () => {
    postMock.mockResolvedValue(
      completedResponse({ analysisTldr: "   \n  " }) as never,
    );

    renderPanel();
    await flush();

    expect(screen.queryByLabelText("Investigation summary")).toBeNull();
  });

  test("never shows a summary before the report it describes is published", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        analysisMarkdown: null,
        analysisTldr: TLDR,
        isAnalysisPending: true,
      }) as never,
    );

    renderPanel();
    await flush();

    expect(screen.queryByLabelText("Investigation summary")).toBeNull();
    expect(screen.queryByText(TLDR)).toBeNull();
    expect(screen.getByText("Preparing the final report")).toBeVisible();
  });

  test("appears on the poll that publishes the report", async () => {
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          analysisMarkdown: null,
          analysisTldr: null,
          isAnalysisPending: true,
        }) as never,
      )
      .mockResolvedValue(completedResponse({ analysisTldr: TLDR }) as never);

    renderPanel();
    await flush();
    expect(screen.queryByLabelText("Investigation summary")).toBeNull();

    await advanceFastPolls();

    expect(screen.getByLabelText("Investigation summary")).toHaveTextContent(
      TLDR,
    );
  });

  test("is not shown for a run that never completed", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Error,
          analysisTldr: TLDR,
          errorMessage: "The provider timed out.",
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    expect(screen.queryByLabelText("Investigation summary")).toBeNull();
    expect(screen.getByTestId("investigation-error")).toBeVisible();
    expect(screen.getByTestId("investigation-error-details")).toHaveTextContent(
      "The provider timed out.",
    );
  });

  /*
   * The report is recomputed from the feed on every poll, so it can vanish
   * (a deleted feed item) while the run stays Completed. The summary must go
   * with it — a summary of a report the reader cannot see is worse than none.
   * Cadence matters: a settled Recommended run polls at the SETTLED interval,
   * so advancing by the fast interval would make this pass vacuously.
   */
  test("drops the summary if the report it describes disappears on a later poll", async () => {
    postMock
      .mockResolvedValueOnce(completedResponse({ analysisTldr: TLDR }) as never)
      .mockResolvedValue(
        completedResponse({
          analysisMarkdown: null,
          analysisTldr: TLDR,
        }) as never,
      );

    renderPanel();
    await flush();
    expect(screen.getByLabelText("Investigation summary")).toHaveTextContent(
      TLDR,
    );

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(postMock).toHaveBeenCalledTimes(2);
    expect(screen.queryByLabelText("Investigation summary")).toBeNull();
    expect(screen.queryByText(TLDR)).toBeNull();
  });

  /*
   * "Never attributed to the wrong run" — the same subject can be
   * re-investigated, and the previous run's summary must not survive onto the
   * new run's report.
   */
  test("does not carry a summary over to a new run on the same subject", async () => {
    const nextAnalysis: string = "## Root cause\n\nA second, different cause.";
    postMock
      .mockResolvedValueOnce(completedResponse({ analysisTldr: TLDR }) as never)
      .mockResolvedValue(
        completedResponse({
          runId: NEXT_RUN_ID,
          analysisMarkdown: nextAnalysis,
          analysisTldr: null,
        }) as never,
      );

    renderPanel();
    await flush();
    expect(screen.getByLabelText("Investigation summary")).toBeInTheDocument();

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(screen.queryByLabelText("Investigation summary")).toBeNull();
    expect(screen.queryByText(TLDR)).toBeNull();
    expect(screen.getByTestId("investigation-markdown")).toHaveTextContent(
      "A second, different cause.",
    );
  });

  /*
   * The module's threat model is "the worst a prompt injection achieves is a
   * misleading sentence". That holds only while the summary is rendered as
   * inert text — never as markdown, never as HTML.
   */
  test("renders hostile summary content inertly, as text", async () => {
    const hostile: string =
      '<img src=x onerror="window.__pwned = true"> **bold** [link](https://evil.example)';
    postMock.mockResolvedValue(
      completedResponse({ analysisTldr: hostile }) as never,
    );

    renderPanel();
    await flush();

    const summary: HTMLElement = screen.getByLabelText("Investigation summary");
    expect(summary).toHaveTextContent(hostile);
    expect(summary.querySelector("img")).toBeNull();
    expect(summary.querySelector("a")).toBeNull();
    expect(
      (window as unknown as { __pwned?: boolean }).__pwned,
    ).toBeUndefined();
    // The summary never reaches the markdown renderer.
    expect(
      markdownTexts().some((text: string): boolean => {
        return text.includes("__pwned");
      }),
    ).toBe(false);
  });

  test("drops the previous subject's summary the moment the subject changes", async () => {
    const nextSubject: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(completedResponse({ analysisTldr: TLDR }) as never)
      .mockReturnValueOnce(nextSubject.promise as never);

    const view: ReturnType<typeof render> = renderPanel();
    await flush();
    expect(screen.getByLabelText("Investigation summary")).toBeInTheDocument();

    view.rerender(
      <InvestigationPanel subjectType="alert" subjectId={ALERT_ID} />,
    );
    await flush();

    expect(screen.queryByLabelText("Investigation summary")).toBeNull();

    await resolveDeferred(
      nextSubject,
      completedResponse({
        runId: NEXT_RUN_ID,
        analysisTldr: "The alert cleared on its own after the pod restarted.",
      }),
    );

    expect(screen.getByLabelText("Investigation summary")).toHaveTextContent(
      "The alert cleared on its own after the pod restarted.",
    );
  });
});

/*
 * The verdict prompt is a single question with two answers, so both choices
 * live in one labelled group; once answered it collapses to the recorded
 * verdict plus a way back. These tests pin that shape — the earlier suites
 * cover the request/optimistic-state contract behind it.
 */
describe("InvestigationPanel verdict control", () => {
  function verdictGroup(): HTMLElement | null {
    return screen.queryByRole("group", { name: "Was this analysis correct?" });
  }

  /*
   * Side by side at their own width, the two answers reached 2px past a
   * 320px card. On a phone they share the row, half each, and from sm up
   * they sit at their own width beside the question again.
   */
  test("on a phone the two answers share the row; from sm up they keep their own width", async () => {
    postMock.mockResolvedValue(completedResponse() as never);
    isReaderOpeningTheReport = true;

    renderPanel();
    await flush();

    const group: HTMLElement = verdictGroup()!;
    expect(group).toHaveClass("flex", "w-full", "sm:inline-flex", "sm:w-auto");
    expect(group.parentElement).toHaveClass("w-full", "sm:w-auto");
    for (const name of ["Confirmed", "Rejected"]) {
      const answer: HTMLElement = within(group).getByRole("button", { name });
      expect(answer).toHaveClass(
        "min-w-0",
        "flex-1",
        "justify-center",
        "sm:flex-none",
      );
    }
  });

  test("offers both verdicts inside one labelled group", async () => {
    postMock.mockResolvedValue(completedResponse() as never);

    renderPanel();
    await flush();

    const group: HTMLElement = verdictGroup()!;
    expect(group).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Confirmed" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Rejected" }),
    ).toBeInTheDocument();
    expect(group).toContainElement(
      screen.getByRole("button", { name: "Confirmed" }),
    );
    expect(group).toContainElement(
      screen.getByRole("button", { name: "Rejected" }),
    );
  });

  test("collapses to the recorded verdict and back again through Change", async () => {
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockResolvedValueOnce(successfulResponse({}) as never);

    renderPanel();
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Rejected" }));
    await flush();

    expect(verdictGroup()).toBeNull();
    expect(screen.getByText(/You rejected this analysis/)).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Change" }));

    expect(verdictGroup()).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Confirmed" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Rejected" })).toBeEnabled();
    // Reopening the prompt must not itself save anything.
    expect(postMock).toHaveBeenCalledTimes(2);
  });

  test("locks both choices while a verdict is saving", async () => {
    const save: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockReturnValueOnce(save.promise as never);

    renderPanel();
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Confirmed" }));
    await flush();

    // Optimistic: the pill replaces the prompt immediately.
    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Change" }));
    expect(screen.getByRole("button", { name: "Confirmed" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Rejected" })).toBeDisabled();

    await resolveDeferred(save, successfulResponse({}));

    expect(screen.getByRole("button", { name: "Confirmed" })).toBeEnabled();
  });

  test("shows the run status as a badge in the card header", async () => {
    postMock.mockResolvedValue(completedResponse() as never);

    renderPanel();
    await flush();

    expect(
      screen.getByTestId("ai-card-step-investigation-pill"),
    ).toHaveTextContent("Completed");
  });
});

/*
 * A verdict judges the report on screen. The rating row used to render for
 * every completed run and disable both answers whenever there was no report
 * (still being prepared, finished without one, or dropped on a later poll),
 * which asked a question nobody could answer. It is now left out in all of
 * those states, the frame around the completed-run actions is not drawn
 * empty, and the only time the answers are disabled is while a save is in
 * flight.
 */
describe("InvestigationPanel rating availability", () => {
  function ratingHeading(): HTMLElement | null {
    return screen.queryByRole("heading", {
      name: "Was this analysis correct?",
    });
  }

  function ratingGroup(): HTMLElement | null {
    return screen.queryByRole("group", { name: "Was this analysis correct?" });
  }

  function actionsFrame(): HTMLElement | null {
    return screen.queryByTestId("investigation-actions");
  }

  function verdictAnswers(): Array<HTMLButtonElement> {
    return screen.queryAllByRole("button", {
      name: /^(Confirmed|Rejected)$/,
    }) as Array<HTMLButtonElement>;
  }

  function disabledVerdictAnswers(): Array<string> {
    return verdictAnswers()
      .filter((button: HTMLButtonElement): boolean => {
        return button.disabled;
      })
      .map((button: HTMLButtonElement): string => {
        return (button.textContent || "").trim();
      });
  }

  function expectNoRating(): void {
    expect(ratingHeading()).toBeNull();
    expect(screen.queryByText("Was this analysis correct?")).toBeNull();
    expect(ratingGroup()).toBeNull();
    expect(verdictAnswers()).toEqual([]);
    expect(screen.queryByText(/You (confirmed|rejected) this/)).toBeNull();
    expect(screen.queryByRole("button", { name: "Change" })).toBeNull();
    expect(screen.queryByText(/Your verdict helps measure/)).toBeNull();
  }

  function expectRatingOffered(): void {
    expect(ratingHeading()).toBeVisible();
    const group: HTMLElement | null = ratingGroup();
    expect(group).not.toBeNull();
    expect(
      within(group!).getByRole("button", { name: "Confirmed" }),
    ).toBeEnabled();
    expect(
      within(group!).getByRole("button", { name: "Rejected" }),
    ).toBeEnabled();
    expect(actionsFrame()).toContainElement(group);
  }

  function noReportResponse(
    overrides: Partial<InvestigationPayloadOptions> = {},
  ): ApiResponse {
    return completedResponse({
      analysisMarkdown: null,
      isAnalysisPending: false,
      codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
      ...overrides,
    });
  }

  /*
   * An API replica from before the report was published alongside the run
   * sends neither `analysisMarkdown` nor `isAnalysisPending`, so the panel
   * reads it as complete with nothing to show.
   */
  function legacyCompletedResponse(): ApiResponse {
    return successfulResponse({
      run: {
        _id: RUN_ID,
        status: AIRunStatus.Completed,
        errorMessage: null,
        toolCallCount: 1,
        totalTokens: 10,
        humanVerdict: null,
        codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        completedAt: COMPLETED_AT,
      },
      events: [activityEvent],
    });
  }

  test("offers no rating while the report is being prepared, then enabled answers once it lands", async () => {
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: true,
          codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
        }) as never,
      )
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        }) as never,
      );

    renderPanel();
    await flush();

    expect(screen.getByText("Preparing the final report")).toBeVisible();
    expectNoRating();
    // Nothing is decided yet, so no empty frame is drawn under the notice.
    expect(actionsFrame()).toBeNull();
    expect(isCodeFixHandedOn()).toBe(false);

    await tick(POLL_INTERVAL_MS);

    expect(postMock).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("investigation-markdown")).toHaveTextContent(
      "The database connection pool was exhausted.",
    );
    expectRatingOffered();
  });

  test.each([
    ["incident", INCIDENT_ID, "/ai-investigation/incident"],
    ["alert", ALERT_ID, "/ai-investigation/alert"],
  ] as Array<[InvestigationSubjectType, ObjectID, string]>)(
    "offers no rating on an %s whose run finished without a report",
    async (
      subjectType: InvestigationSubjectType,
      subjectId: ObjectID,
      path: string,
    ) => {
      postMock.mockResolvedValue(noReportResponse() as never);

      renderPanel({ subjectType, subjectId });
      await flush();

      expect(requestPath(0)).toContain(path);
      expect(screen.getByText("No report")).toBeVisible();
      expect(
        screen.getByText("No investigation report was published."),
      ).toBeVisible();
      expectNoRating();
      expect(actionsFrame()).toBeNull();
      // The run's own working is still there to read.
      expect(detailsToggle()).toHaveTextContent("Investigation activity");
    },
  );

  test("does not show a verdict stored on a run that has no report", async () => {
    const onVerdictChange: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(
      noReportResponse({ humanVerdict: AIRunHumanVerdict.Confirmed }) as never,
    );

    renderPanel({ onVerdictChange });
    await flush();

    expectNoRating();
    expect(actionsFrame()).toBeNull();
    // The header leaves it out on the same terms.
    expect(
      onVerdictChange.mock.calls.filter((call: Array<unknown>): boolean => {
        return call[0] !== null;
      }),
    ).toEqual([]);
  });

  /*
   * The fix in the code is the Remediation step's now, and its pull request
   * is written from the report: a Recommended run that published none
   * offers neither a rating nor a fix, so no frame is drawn either.
   */
  test("draws no frame for a Recommended run without a report, and hands no fix on", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        analysisMarkdown: null,
        isAnalysisPending: false,
        codeFixRecommendation: AIRunCodeFixRecommendation.Recommended,
      }) as never,
    );

    renderPanel();
    await flush();

    expect(actionsFrame()).toBeNull();
    expect(
      screen.queryByRole("heading", { name: "Act on this investigation" }),
    ).toBeNull();
    expect(isCodeFixHandedOn()).toBe(false);
    expectNoRating();
  });

  test("an API replica that predates report publication offers no rating", async () => {
    postMock.mockResolvedValue(legacyCompletedResponse() as never);

    renderPanel();
    await flush();

    expect(
      screen.getByTestId("ai-card-step-investigation-pill"),
    ).toHaveTextContent("Completed");
    expect(
      screen.getByText("No investigation report was published."),
    ).toBeVisible();
    expectNoRating();
    expect(actionsFrame()).toBeNull();
  });

  test("a whitespace-only report is no report to rate", async () => {
    postMock.mockResolvedValue(
      noReportResponse({ analysisMarkdown: "  \n\t \n  " }) as never,
    );

    renderPanel();
    await flush();

    expect(screen.queryByTestId("investigation-markdown")).toBeNull();
    expect(
      screen.getByText("No investigation report was published."),
    ).toBeVisible();
    expectNoRating();
    expect(actionsFrame()).toBeNull();
  });

  test.each(
    Object.values(AIRunStatus).filter((status: AIRunStatus): boolean => {
      return status !== AIRunStatus.Completed;
    }),
  )(
    "offers no rating for a %s run, even when a report string comes with it",
    async (status: AIRunStatus) => {
      postMock.mockResolvedValue(
        successfulResponse(
          investigationPayload({
            status,
            analysisMarkdown: ANALYSIS,
            humanVerdict: AIRunHumanVerdict.Rejected,
            codeFixRecommendation: AIRunCodeFixRecommendation.Recommended,
            events: [activityEvent],
          }),
        ) as never,
      );

      renderPanel();
      await flush();

      expect(
        screen.getByTestId("ai-card-step-investigation-pill"),
      ).toBeVisible();
      expectNoRating();
      expect(actionsFrame()).toBeNull();
      expect(isCodeFixHandedOn()).toBe(false);
    },
  );

  test("removes the rating when the report disappears and restores the stored verdict when it returns", async () => {
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        }) as never,
      )
      .mockResolvedValueOnce(
        noReportResponse({ humanVerdict: AIRunHumanVerdict.Rejected }) as never,
      )
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
          humanVerdict: AIRunHumanVerdict.Rejected,
        }) as never,
      );

    renderPanel();
    await flush();
    expectRatingOffered();

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(postMock).toHaveBeenCalledTimes(2);
    expect(
      screen.getByText("No investigation report was published."),
    ).toBeVisible();
    expectNoRating();
    expect(actionsFrame()).toBeNull();

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(postMock).toHaveBeenCalledTimes(3);
    expect(ratingHeading()).toBeVisible();
    expect(screen.getByText(/You rejected this analysis/)).toBeVisible();
    expect(screen.getByRole("button", { name: "Change" })).toBeVisible();
  });

  test("a report that disappears mid-save takes the row with it, and the saved verdict shows when it returns", async () => {
    const save: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        }) as never,
      )
      .mockReturnValueOnce(save.promise as never)
      .mockResolvedValueOnce(noReportResponse() as never)
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
          humanVerdict: AIRunHumanVerdict.Confirmed,
        }) as never,
      );

    renderPanel();
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Confirmed" }));
    await flush();

    expect(requestPath(1)).toContain("/ai-investigation/verdict");
    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(postMock).toHaveBeenCalledTimes(3);
    expectNoRating();
    expect(actionsFrame()).toBeNull();

    await resolveDeferred(save, successfulResponse({}));

    expectNoRating();
    expect(screen.queryByRole("alert")).toBeNull();

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(postMock).toHaveBeenCalledTimes(4);
    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("a failed save's error leaves with the row when the report disappears", async () => {
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        }) as never,
      )
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          500,
          { message: "Verdict storage is unavailable." },
          {},
        ) as never,
      )
      .mockResolvedValueOnce(noReportResponse() as never);

    renderPanel();
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Rejected" }));
    await flush();

    expect(screen.getByRole("alert")).toHaveTextContent(
      "Could not save your verdict",
    );

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(postMock).toHaveBeenCalledTimes(3);
    expectNoRating();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByText(/Verdict storage is unavailable/)).toBeNull();
  });

  test("drops the previous subject's rating when navigating to a subject without a report", async () => {
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          humanVerdict: AIRunHumanVerdict.Confirmed,
        }) as never,
      )
      .mockResolvedValueOnce(noReportResponse({ runId: NEXT_RUN_ID }) as never);

    const view: ReturnType<typeof render> = renderPanel();
    await flush();
    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();

    view.rerender(
      <InvestigationPanel subjectType="alert" subjectId={ALERT_ID} />,
    );
    await flush();

    expect(requestPath(1)).toContain("/ai-investigation/alert");
    expect(
      screen.getByText("No investigation report was published."),
    ).toBeVisible();
    expectNoRating();
    expect(actionsFrame()).toBeNull();
  });

  test("a new run on the same subject hides the rating until its own report lands, then asks afresh", async () => {
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
          humanVerdict: AIRunHumanVerdict.Confirmed,
        }) as never,
      )
      .mockResolvedValueOnce(
        completedResponse({
          runId: NEXT_RUN_ID,
          analysisMarkdown: null,
          isAnalysisPending: true,
          codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
        }) as never,
      )
      .mockResolvedValueOnce(
        completedResponse({
          runId: NEXT_RUN_ID,
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        }) as never,
      );

    renderPanel();
    await flush();
    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(screen.getByText("Preparing the final report")).toBeVisible();
    expectNoRating();
    expect(actionsFrame()).toBeNull();

    await tick(POLL_INTERVAL_MS);

    expect(postMock).toHaveBeenCalledTimes(3);
    expectRatingOffered();
    // The previous run's verdict is not carried onto the new report.
    expect(screen.queryByText(/You confirmed this analysis/)).toBeNull();
  });

  /*
   * The invariant behind the fix, across every completed-run shape: the
   * row is either absent or offers two working answers. It never sits on
   * the card with both disabled.
   */
  test.each([
    {
      label: "a report",
      response: (): ApiResponse => {
        return completedResponse();
      },
      offersRating: true,
    },
    {
      label: "a report with no fix recommended",
      response: (): ApiResponse => {
        return completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        });
      },
      offersRating: true,
    },
    {
      label: "a report whose recommendation is still pending",
      response: (): ApiResponse => {
        return completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
        });
      },
      offersRating: true,
    },
    {
      label: "a report with a TL;DR and structured evidence",
      response: (): ApiResponse => {
        return completedResponse({
          analysisTldr: TLDR,
          evidence: [],
          references: [],
        });
      },
      offersRating: true,
    },
    {
      label: "a report being prepared",
      response: (): ApiResponse => {
        return completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: true,
        });
      },
      offersRating: false,
    },
    {
      label: "a report being prepared with a stored verdict",
      response: (): ApiResponse => {
        return completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: true,
          humanVerdict: AIRunHumanVerdict.Rejected,
        });
      },
      offersRating: false,
    },
    {
      label: "no report and a Recommended fix",
      response: (): ApiResponse => {
        return completedResponse({ analysisMarkdown: null });
      },
      offersRating: false,
    },
    {
      label: "no report and no fix",
      response: (): ApiResponse => {
        return noReportResponse();
      },
      offersRating: false,
    },
    {
      label: "no report and no recorded steps",
      response: (): ApiResponse => {
        return noReportResponse({
          events: [],
          toolCallCount: 0,
          totalTokens: 0,
        });
      },
      offersRating: false,
    },
    {
      label: "a whitespace-only report",
      response: (): ApiResponse => {
        return noReportResponse({ analysisMarkdown: " \n " });
      },
      offersRating: false,
    },
    {
      label: "an API replica that predates report publication",
      response: (): ApiResponse => {
        return legacyCompletedResponse();
      },
      offersRating: false,
    },
  ])(
    "for $label the rating is offered=$offersRating and never disabled at rest",
    async (scenario: {
      label: string;
      response: () => ApiResponse;
      offersRating: boolean;
    }) => {
      postMock.mockResolvedValue(scenario.response() as never);

      renderPanel();
      await flush();

      expect(ratingHeading() !== null).toBe(scenario.offersRating);
      expect(ratingGroup() !== null).toBe(scenario.offersRating);
      expect(disabledVerdictAnswers()).toEqual([]);
      /*
       * The frame is drawn exactly when it holds the rating: the fix in the
       * code is the Remediation step's.
       */
      expect(actionsFrame() !== null).toBe(scenario.offersRating);
    },
  );

  test("the answers are disabled only while a save is in flight", async () => {
    const save: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockReturnValueOnce(save.promise as never);

    renderPanel();
    await flush();
    expect(disabledVerdictAnswers()).toEqual([]);

    fireEvent.click(screen.getByRole("button", { name: "Rejected" }));
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Change" }));

    expect(disabledVerdictAnswers()).toEqual(["Confirmed", "Rejected"]);

    await resolveDeferred(save, successfulResponse({}));

    expect(disabledVerdictAnswers()).toEqual([]);
    expectRatingOffered();
  });
});

/*
 * On a private incident's page a verdict takes what editing the incident
 * takes, as the server holds it: one verdict replaces another's. The
 * reader's REAL permission snapshot, under the scope the page's layout
 * provides (PrivateRecordScope).
 */
describe("InvestigationPanel verdict on a private record", () => {
  const MEMBER_TEAM_ID: string = "66666666-6666-4666-8666-666666666666";
  const OWNING_TEAM_ID: string = "77777777-7777-4777-8777-777777777777";
  const REASON: string =
    "This incident is private, so it is changed only with the permissions of the teams that own it, and Restricted, your team that owns it, may not do this.";

  function row(permission: Permission, teamId: string): UserPermission {
    return {
      _type: "UserPermission",
      permission: permission,
      labelIds: [],
      isBlockPermission: false,
      teamId: new ObjectID(teamId),
    };
  }

  // Another team of theirs changes every public incident of the project.
  function keepPermissions(ofTheTeamThatOwnsIt: Permission): void {
    keepProjectPermissionsInTab({
      _type: "UserTenantAccessPermission",
      projectId: new ObjectID(PROJECT_ID),
      permissions: [
        row(Permission.ProjectMember, MEMBER_TEAM_ID),
        row(ofTheTeamThatOwnsIt, OWNING_TEAM_ID),
      ],
    });
  }

  function renderOnPrivateIncident(): void {
    const held: HeldPermissions | null = PermissionGate.getHeldOnPrivateRecord({
      isPrivate: true,
      isOwnedByReader: false,
      owningTeamIds: [OWNING_TEAM_ID],
    });
    expect(held).not.toBeNull();

    render(
      <PrivateRecordScopeContext.Provider
        value={{ tableName: "Incident", held: held!, reason: REASON }}
      >
        <InvestigationPanel subjectType="incident" subjectId={INCIDENT_ID} />
      </PrivateRecordScopeContext.Provider>,
    );
  }

  beforeEach(() => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    PermissionGate.clearPermissionPropsCache();
    goTo(`/dashboard/${PROJECT_ID}/incidents/${INCIDENT_ID.toString()}`);
  });

  afterEach(() => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    PermissionGate.clearPermissionPropsCache();
  });

  test("a reader whose team that owns it may only view it gives none, and is told why", async () => {
    keepPermissions(Permission.Viewer);
    postMock.mockResolvedValue(completedResponse() as never);

    renderOnPrivateIncident();
    await flush();

    expect(screen.queryByRole("button", { name: "Confirmed" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Rejected" })).toBeNull();
    expect(
      screen.getByTestId("investigation-verdict-locked"),
    ).toHaveTextContent(
      `You do not have permission to update this Incident. ${REASON}`,
    );
  });

  test("such a reader sees a responder's verdict, with no way to change it", async () => {
    keepPermissions(Permission.Viewer);
    postMock.mockResolvedValue(
      completedResponse({
        humanVerdict: AIRunHumanVerdict.Confirmed,
      }) as never,
    );

    renderOnPrivateIncident();
    await flush();

    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();
    expect(screen.queryByRole("button", { name: "Change" })).toBeNull();
  });

  test("a reader whose team that owns it may change it gives one", async () => {
    keepPermissions(Permission.IncidentMember);
    postMock.mockResolvedValue(completedResponse() as never);

    renderOnPrivateIncident();
    await flush();

    expect(screen.getByRole("button", { name: "Confirmed" })).toBeEnabled();
    expect(screen.queryByTestId("investigation-verdict-locked")).toBeNull();
  });
});

/*
 * The server-authored recommendation decides whether a completed
 * investigation's fix in the code is offered. The offer is the Remediation
 * step's now (block 43: a pull request is a fix), so the panel hands it on:
 * that the investigation on screen recommends one, and which run it is.
 */
describe("InvestigationPanel code-fix recommendation", () => {
  test("hands the fix in the code on only for an explicit Recommended decision", async () => {
    postMock.mockResolvedValue(completedResponse() as never);

    renderPanel();
    await flush();

    expect(lastRemediationStepProps().codeFix).toEqual({
      isRecommended: true,
      investigationRunId: RUN_ID,
    });
    // The investigation draws no fix action of its own.
    expect(screen.queryByText("Act on this investigation")).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Open Fix PR from this analysis" }),
    ).toBeNull();
    expect(screen.getByText("Was this analysis correct?")).toBeVisible();
  });

  /*
   * With AI off the step asks nothing about the fix (its suite), and the
   * server would answer nothing: the recommendation itself is a fact of the
   * report, and the rating stays.
   */
  test("with the project's AI switched off, keeps the rating and still says what the report recommends", async () => {
    const projectSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ProjectUtil, "getCurrentProject")
      .mockReturnValue(
        Object.assign(new Project(), { enableAi: false }) as Project,
      );
    postMock.mockResolvedValue(completedResponse() as never);

    try {
      renderPanel();
      await flush();

      expect(isCodeFixHandedOn()).toBe(true);
      expect(screen.queryByText("Act on this investigation")).toBeNull();
      expect(screen.getByText("Was this analysis correct?")).toBeVisible();
    } finally {
      projectSpy.mockRestore();
    }
  });

  test("hands no fix on for NotRecommended but retains verdict controls", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
      }) as never,
    );

    renderPanel();
    await flush();

    expect(isCodeFixHandedOn()).toBe(false);
    expect(lastRemediationStepProps().codeFix?.investigationRunId).toBe(RUN_ID);
    expect(screen.queryByText("Act on this investigation")).toBeNull();
    expect(screen.getByText("Was this analysis correct?")).toBeVisible();
    expect(screen.getByRole("button", { name: "Confirmed" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Rejected" })).toBeEnabled();
  });

  test("fails closed for a legacy row with no recommendation or completion time", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        codeFixRecommendation: undefined,
        completedAt: undefined,
      }) as never,
    );

    renderPanel();
    await flush();

    expect(isCodeFixHandedOn()).toBe(false);
    expect(screen.getByText("Was this analysis correct?")).toBeVisible();
    expect(jest.getTimerCount()).toBe(1);

    await advanceFastPolls(4);
    expect(postMock).toHaveBeenCalledTimes(1);
  });

  test("fails closed at fast cadence for an old row with no recommendation", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        codeFixRecommendation: undefined,
        completedAt: OLD_COMPLETED_AT,
      }) as never,
    );

    renderPanel();
    await flush();

    expect(isCodeFixHandedOn()).toBe(false);
    expect(jest.getTimerCount()).toBe(1);

    await advanceFastPolls(4);
    expect(postMock).toHaveBeenCalledTimes(1);
  });

  test("polls a recent missing decision and hands the fix on when it settles", async () => {
    postMock
      .mockResolvedValueOnce(
        completedResponse({ codeFixRecommendation: undefined }) as never,
      )
      .mockResolvedValueOnce(completedResponse() as never);

    renderPanel();
    await flush();

    expect(isCodeFixHandedOn()).toBe(false);
    expect(screen.getByText("Was this analysis correct?")).toBeVisible();
    expect(jest.getTimerCount()).toBe(2);

    await advanceFastPolls();

    expect(postMock).toHaveBeenCalledTimes(2);
    expect(isCodeFixHandedOn()).toBe(true);
    expect(jest.getTimerCount()).toBe(1);
  });

  test("applies Pending to Recommended when no other signature field changes", async () => {
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
        }) as never,
      )
      .mockResolvedValueOnce(completedResponse() as never);

    renderPanel();
    await flush();

    expect(screen.getByText("Completed")).toBeVisible();
    expect(isCodeFixHandedOn()).toBe(false);
    expect(postMock).toHaveBeenCalledTimes(1);
    expect(jest.getTimerCount()).toBe(2);

    await advanceFastPolls();

    expect(postMock).toHaveBeenCalledTimes(2);
    expect(isCodeFixHandedOn()).toBe(true);
    expect(jest.getTimerCount()).toBe(1);
  });

  test("does not present explicit Pending as an active investigation", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
      }) as never,
    );

    renderPanel();
    await flush();

    expect(screen.getByText("Completed")).toBeVisible();
    expect(screen.queryByText("Investigating…")).toBeNull();
    expect(
      document.querySelector('[class~="motion-safe:animate-ping"]'),
    ).toBeNull();
    expect(isCodeFixHandedOn()).toBe(false);
  });

  test("tolerates a browser clock behind the server while Pending settles", async () => {
    jest.setSystemTime(new Date("2026-08-07T11:59:55.000Z"));
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
        }) as never,
      )
      .mockResolvedValueOnce(completedResponse() as never);

    renderPanel();
    await flush();
    expect(isCodeFixHandedOn()).toBe(false);

    await advanceFastPolls();
    expect(isCodeFixHandedOn()).toBe(true);
  });

  test("tolerates a browser clock ahead of the server for explicit Pending", async () => {
    jest.setSystemTime(new Date("2026-08-07T12:05:00.000Z"));
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
        }) as never,
      )
      .mockResolvedValueOnce(completedResponse() as never);

    renderPanel();
    await flush();
    expect(isCodeFixHandedOn()).toBe(false);

    await advanceFastPolls();
    expect(isCodeFixHandedOn()).toBe(true);
  });

  test("bounds a permanently Pending decision by time and response count", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
      }) as never,
    );

    renderPanel();
    await flush();

    expect(isCodeFixHandedOn()).toBe(false);
    expect(jest.getTimerCount()).toBe(2);

    await advanceFastPolls(MAX_RECOMMENDATION_POLL_RESPONSES);

    const callsAtSettlement: number = postMock.mock.calls.length;
    expect(callsAtSettlement).toBeGreaterThan(1);
    expect(callsAtSettlement).toBeLessThanOrEqual(
      MAX_RECOMMENDATION_POLL_RESPONSES + 1,
    );
    expect(isCodeFixHandedOn()).toBe(false);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(jest.getTimerCount()).toBe(1);

    await advanceFastPolls(4);
    expect(postMock).toHaveBeenCalledTimes(callsAtSettlement);
  });

  test("keeps Pending polls sequential when a response is slow", async () => {
    const slowPending: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
        }) as never,
      )
      .mockReturnValueOnce(slowPending.promise as never)
      .mockResolvedValueOnce(completedResponse() as never);

    renderPanel();
    await flush();
    await advanceFastPolls();
    expect(postMock).toHaveBeenCalledTimes(2);

    await advanceFastPolls(5);
    expect(postMock).toHaveBeenCalledTimes(2);

    await resolveDeferred(
      slowPending,
      completedResponse({
        codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
      }),
    );
    await advanceFastPolls();

    expect(postMock).toHaveBeenCalledTimes(3);
    expect(isCodeFixHandedOn()).toBe(true);
  });

  test("stops failed Pending polls at the independent deadline", async () => {
    const failedPoll: HTTPErrorResponse = new HTTPErrorResponse(
      503,
      { message: "temporarily unavailable" },
      {},
    );
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
        }) as never,
      )
      .mockResolvedValue(failedPoll as never);

    renderPanel();
    await flush();
    await advanceFastPolls(MAX_RECOMMENDATION_POLL_RESPONSES);

    const callsAtDeadline: number = postMock.mock.calls.length;
    expect(callsAtDeadline).toBeGreaterThan(1);
    expect(isCodeFixHandedOn()).toBe(false);
    expect(screen.queryByRole("alert")).toBeNull();

    await advanceFastPolls(4);
    expect(postMock).toHaveBeenCalledTimes(callsAtDeadline);
  });

  test("a hung Pending request never overlaps before or after the deadline", async () => {
    const hungPoll: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
        }) as never,
      )
      .mockReturnValueOnce(hungPoll.promise as never);

    renderPanel();
    await flush();
    await advanceFastPolls();
    expect(postMock).toHaveBeenCalledTimes(2);

    await tick(RECOMMENDATION_SETTLEMENT_MAX_AGE_MS);
    expect(isCodeFixHandedOn()).toBe(false);
    expect(postMock).toHaveBeenCalledTimes(2);

    /* Settled cadence must reuse the still-hung request, not overlap it. */
    await tick(SETTLED_POLL_INTERVAL_MS);
    expect(postMock).toHaveBeenCalledTimes(2);
  });
});

/*
 * Opening the fix pull request is the Remediation step's now (its suite,
 * RemediationCodeFix); the panel hands it the record and the run the pull
 * request is written from, afresh for every record and every run.
 */
describe("InvestigationPanel completed actions", () => {
  test("hands the step the incident, the investigation's stage and its run", async () => {
    postMock.mockResolvedValue(completedResponse() as never);

    render(
      <InvestigationPanel
        subjectType="incident"
        subjectId={INCIDENT_ID}
        isRecordResolved={true}
      />,
    );
    await flush();

    const props: RemediationStepProps = lastRemediationStepProps();
    expect(props.incidentId?.toString()).toBe(INCIDENT_ID.toString());
    expect(props.alertId).toBeUndefined();
    expect(props.investigationStage).toBe("reported");
    expect(props.isRecordResolved).toBe(true);
    expect(props.codeFix).toEqual({
      isRecommended: true,
      investigationRunId: RUN_ID,
    });
    expect(props.aiCardFold).toBe("full");
    // The step is drawn under the investigation, inside the one card.
    expect(screen.getByTestId("ai-card-steps")).toContainElement(
      screen.getByTestId("remediation-step"),
    );
  });

  test("hands the next subject's run on after navigation, never the last one's", async () => {
    const nextAnalysis: string =
      "## Alert root cause\n\nA deployment removed the required credential.";
    const nextSubject: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockReturnValueOnce(nextSubject.promise as never);

    const view: ReturnType<typeof render> = renderPanel();
    await flush();
    expect(lastRemediationStepProps().codeFix?.investigationRunId).toBe(RUN_ID);

    view.rerender(
      <InvestigationPanel subjectType="alert" subjectId={ALERT_ID} />,
    );
    await flush();

    // The alert's investigation is not read yet: no run of the incident's.
    expect(lastRemediationStepProps().alertId?.toString()).toBe(
      ALERT_ID.toString(),
    );
    expect(lastRemediationStepProps().incidentId).toBeUndefined();
    expect(isCodeFixHandedOn()).toBe(false);

    await resolveDeferred(
      nextSubject,
      completedResponse({
        runId: NEXT_RUN_ID,
        analysisMarkdown: nextAnalysis,
      }),
    );

    expect(screen.getByTestId("investigation-markdown")).toHaveTextContent(
      "A deployment removed the required credential.",
    );
    expect(lastRemediationStepProps().codeFix).toEqual({
      isRecommended: true,
      investigationRunId: NEXT_RUN_ID,
    });
  });

  test("resets the verdict and hands the new run on when the same subject gets a new run", async () => {
    const nextAnalysis: string =
      "## New root cause\n\nA later investigation found a certificate rollover.";
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockResolvedValueOnce(successfulResponse({}) as never)
      .mockResolvedValueOnce(
        completedResponse({
          runId: NEXT_RUN_ID,
          analysisMarkdown: nextAnalysis,
        }) as never,
      );

    renderPanel();
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Confirmed" }));
    await flush();

    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(screen.getByTestId("investigation-markdown")).toHaveTextContent(
      "A later investigation found a certificate rollover.",
    );
    expect(screen.queryByText(/You confirmed this analysis/)).toBeNull();
    expect(lastRemediationStepProps().codeFix).toEqual({
      isRecommended: true,
      investigationRunId: NEXT_RUN_ID,
    });
    expect(screen.getByRole("button", { name: "Confirmed" })).toBeEnabled();
  });

  test("binds a verdict to the displayed run even without a fix recommendation", async () => {
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        }) as never,
      )
      .mockResolvedValueOnce(successfulResponse({}) as never);

    renderPanel();
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Confirmed" }));
    await flush();

    expect(requestPath(1)).toContain("/ai-investigation/verdict");
    expect(postRequestAt(1).data).toEqual({
      subjectType: "incident",
      subjectId: INCIDENT_ID.toString(),
      investigationRunId: RUN_ID,
      verdict: "Confirmed",
    });
    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();
  });

  test("retains an existing verdict when a fix is not recommended", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        humanVerdict: "Confirmed",
      }) as never,
    );

    renderPanel();
    await flush();

    expect(isCodeFixHandedOn()).toBe(false);
    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();
    expect(screen.getByText("Change")).toBeVisible();
    expect(screen.getByText("Was this analysis correct?")).toBeVisible();
  });

  test("a GET started before verdict save cannot overwrite the saved verdict", async () => {
    const stalePoll: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockReturnValueOnce(stalePoll.promise as never)
      .mockResolvedValueOnce(successfulResponse({}) as never);

    renderPanel();
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS);
    expect(postMock).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByRole("button", { name: "Confirmed" }));
    await flush();
    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();

    await resolveDeferred(stalePoll, completedResponse({ humanVerdict: null }));

    expect(screen.getByText(/You confirmed this analysis/)).toBeVisible();
    expect(screen.queryByRole("button", { name: "Confirmed" })).toBeNull();
  });

  test("rolls back an optimistic verdict when save fails", async () => {
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          500,
          { message: "Verdict storage is unavailable." },
          {},
        ) as never,
      );

    renderPanel();
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Rejected" }));
    await flush();

    expect(screen.getByRole("alert")).toHaveTextContent(
      "Could not save your verdict",
    );
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Verdict storage is unavailable.",
    );
    expect(screen.queryByText(/You rejected this analysis/)).toBeNull();
    expect(screen.getByRole("button", { name: "Rejected" })).toBeEnabled();
  });

  test("ignores a verdict result that resolves after navigation", async () => {
    const staleVerdict: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(
        completedResponse({
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        }) as never,
      )
      .mockReturnValueOnce(staleVerdict.promise as never)
      .mockResolvedValueOnce(
        completedResponse({
          runId: NEXT_RUN_ID,
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        }) as never,
      );

    const view: ReturnType<typeof render> = renderPanel();
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Confirmed" }));
    await flush();

    view.rerender(
      <InvestigationPanel subjectType="alert" subjectId={ALERT_ID} />,
    );
    await flush();
    await resolveDeferred(staleVerdict, successfulResponse({}));

    expect(screen.queryByText(/You confirmed this analysis/)).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("button", { name: "Confirmed" })).toBeEnabled();
  });
});

/*
 * The completed report is laid out for a responder: its Summary in a section
 * of its own, the report section by section, and every query the AI ran with
 * the rows behind it one click away. The payload's `evidence` and
 * `references` drive the interactive parts; older API replicas omit them and
 * the panel must fall back to the markdown alone.
 */
const PRIOR_INCIDENT_ID: string = "66666666-6666-4666-8666-666666666666";
const PRIOR_ALERT_ID: string = "77777777-7777-4777-8777-777777777777";
const REPORT_SUMMARY: string =
  "the connection pool ran dry after the 18:00 deploy.";

const STRUCTURED_REPORT: string = [
  "## \u{1F9E0} AI — Automated Root Cause Analysis",
  "",
  "**Summary** — the connection pool ran dry after the 18:00 deploy [C1].",
  "",
  "**Most likely root cause** — the deploy halved the pool size; this matches prior #6954 [C2].",
  "",
  "**Suggested next steps**",
  "- Roll back the deploy",
  "",
  "**Evidence checked**",
  "- **[C1]** Active incidents (7 total) — 7 row(s)",
  "- **[C2]** Logs 17:20 – 18:20 (1 shown) — 1 row(s)",
  "",
  "---",
  "*Investigated automatically by OneUptime AI — read-only, 2 queries run across your own telemetry using gpt-5. This is an AI-generated first pass; verify before acting.*",
].join("\n");

const EVIDENCE_ITEMS: JSONArray = [
  {
    citationId: "C1",
    toolName: "query_incidents",
    label: "Active incidents (7 total)",
    rowCount: 7,
    durationInMs: 812,
    queryArguments: { state: "active" },
    target: { type: "Incidents" },
    executedAt: "2026-08-07T11:58:00.000Z",
    canLoadRows: true,
  },
  {
    citationId: "C2",
    toolName: "search_logs",
    label: "Logs 17:20 – 18:20 (1 shown)",
    rowCount: 1,
    queryArguments: { bodySearchText: "pool timeout" },
    target: { type: "Logs" },
    executedAt: "2026-08-07T11:59:00.000Z",
    canLoadRows: true,
  },
];

const REFERENCES: JSONArray = [
  {
    kind: "incident",
    number: 6954,
    id: PRIOR_INCIDENT_ID,
    displayNumber: "INC-6954",
    title: "Checkout pool exhausted",
    stateName: "Resolved",
  },
  {
    kind: "alert",
    number: 6954,
    id: PRIOR_ALERT_ID,
    displayNumber: "#6954",
    title: "Webhook failures",
  },
];

interface EvidencePostRequest extends PostRequest {
  headers?: JSONObject | undefined;
}

function structuredResponse(
  overrides: Partial<InvestigationPayloadOptions> = {},
): ApiResponse {
  return completedResponse({
    analysisMarkdown: STRUCTURED_REPORT,
    evidence: EVIDENCE_ITEMS,
    references: REFERENCES,
    ...overrides,
  });
}

function evidenceRowsResponse(citationId: string, text: string): ApiResponse {
  return successfulResponse({
    citationId,
    toolName: "query_incidents",
    label: "Active incidents (7 total)",
    rowCount: 7,
    isTruncated: false,
    executedAt: COMPLETED_AT,
    isPinnedToInvestigationTime: false,
    text,
  });
}

/*
 * Investigation polls and evidence re-runs share API.post, so route by URL:
 * the investigation handler answers the panel's own endpoint and the evidence
 * handler (default: never resolves) answers /ai-investigation/evidence.
 */
function routePosts(handlers: {
  investigation: (request: EvidencePostRequest) => unknown;
  evidence?: ((request: EvidencePostRequest) => unknown) | undefined;
}): void {
  postMock.mockImplementation((request: unknown): unknown => {
    const typedRequest: EvidencePostRequest = request as EvidencePostRequest;

    if (typedRequest.url.toString().includes("/ai-investigation/evidence")) {
      return handlers.evidence
        ? handlers.evidence(typedRequest)
        : new Promise<never>(() => {});
    }

    return handlers.investigation(typedRequest);
  });
}

function evidencePosts(): Array<EvidencePostRequest> {
  return (postMock.mock.calls as Array<Array<EvidencePostRequest>>)
    .map((call: Array<EvidencePostRequest>): EvidencePostRequest => {
      return call[0]!;
    })
    .filter((request: EvidencePostRequest): boolean => {
      return request.url.toString().includes("/ai-investigation/evidence");
    });
}

function investigationPostCount(): number {
  return postMock.mock.calls.length - evidencePosts().length;
}

function lastInlineReferences(): MarkdownInlineReferenceRenderers {
  const calls: Array<Array<MarkdownViewerProps>> = markdownViewerMock.mock
    .calls as Array<Array<MarkdownViewerProps>>;
  return calls[calls.length - 1]![0]!.inlineReferences!;
}

function allMarkdownProps(): Array<MarkdownViewerProps> {
  return (
    markdownViewerMock.mock.calls as Array<Array<MarkdownViewerProps>>
  ).map((call: Array<MarkdownViewerProps>): MarkdownViewerProps => {
    return call[0]!;
  });
}

describe("InvestigationPanel structured report", () => {
  const scrollIntoViewMock: MockFunction = getJestMockFunction();

  beforeEach(() => {
    Object.defineProperty(Element.prototype, "scrollIntoView", {
      configurable: true,
      writable: true,
      value: scrollIntoViewMock,
    });
  });

  afterEach(() => {
    scrollIntoViewMock.mockReset();
    delete (Element.prototype as unknown as { scrollIntoView?: unknown })
      .scrollIntoView;
  });

  test("lifts the report's Summary into its own section above the report", async () => {
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();

    const summary: HTMLElement = screen.getByRole("region", {
      name: "Investigation summary",
    });
    expect(summary).toHaveTextContent(
      "the connection pool ran dry after the 18:00 deploy [C1].",
    );
    expect(within(summary).queryByText("TL;DR")).toBeNull();

    const report: HTMLElement = screen.getByRole("region", {
      name: "Investigation report",
    });
    expect(
      within(report)
        .getAllByRole("heading", { level: 3 })
        .map((heading: HTMLElement): string => {
          return heading.textContent || "";
        }),
    ).toEqual(["Most likely root cause", "Suggested next steps"]);
    expect(report).not.toHaveTextContent("the connection pool ran dry");
    expect(
      summary.compareDocumentPosition(report) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    for (const props of allMarkdownProps()) {
      expect(props.safeMode).toBe(true);
      expect(props.text).not.toContain("Automated Root Cause Analysis");
      expect(props.text).not.toContain("Evidence checked");
      expect(props.text).not.toContain("Investigated automatically");
    }
  });

  test("renders the evidence the API returns, below the report", async () => {
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();

    expect(
      screen
        .getByLabelText("Investigation report")
        .compareDocumentPosition(runDetails()) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    openDetails();

    // The tab carries the query count the old list header used to show.
    expect(detailsTab(/^Evidence checked/)).toHaveTextContent(
      "Evidence checked2",
    );
    const evidence: HTMLElement = evidenceList();
    expect(runDetails()).toContainElement(evidence);
    expect(within(evidence).getAllByRole("listitem")).toHaveLength(2);
    expect(
      within(evidence).getByRole("button", { name: /Active incidents/ }),
    ).toHaveAttribute("aria-expanded", "false");
    // Rendering evidence never re-runs anything by itself.
    expect(evidencePosts()).toHaveLength(0);
    expect(jest.getTimerCount()).toBe(1);
  });

  test("expanding a query POSTs its citation once and shows the rows", async () => {
    routePosts({
      investigation: (): unknown => {
        return Promise.resolve(structuredResponse());
      },
      evidence: (): unknown => {
        return Promise.resolve(
          evidenceRowsResponse("C1", "id | title\n1 | Checkout down"),
        );
      },
    });

    renderPanel();
    await flush();
    openDetails();

    const toggle: HTMLElement = screen.getByRole("button", {
      name: /Active incidents \(7 total\)/,
    });
    fireEvent.click(toggle);
    await flush();

    expect(evidencePosts()).toHaveLength(1);
    expect(evidencePosts()[0]!.data).toEqual({
      subjectType: "incident",
      subjectId: INCIDENT_ID.toString(),
      investigationRunId: RUN_ID,
      citationId: "C1",
    });
    expect(screen.getByText(/Checkout down/)).toBeVisible();

    // Collapse and re-open: served from the cache.
    fireEvent.click(toggle);
    fireEvent.click(toggle);
    await flush();

    expect(evidencePosts()).toHaveLength(1);
    expect(investigationPostCount()).toBe(1);
  });

  test("falls back to the report's own Evidence checked list for an older API", async () => {
    postMock.mockResolvedValue(
      completedResponse({ analysisMarkdown: STRUCTURED_REPORT }) as never,
    );

    renderPanel();
    await flush();
    openDetails();

    const evidence: HTMLElement = evidenceList();
    expect(detailsTab(/^Evidence checked/)).toHaveTextContent(
      "Evidence checked2",
    );
    expect(evidence).toHaveTextContent("Active incidents (7 total)");
    expect(evidence).toHaveTextContent("Logs 17:20 – 18:20 (1 shown)");
    expect(within(evidence).queryAllByRole("button")).toHaveLength(0);
    // No references from an older API, so numbers stay plain text.
    expect(
      lastInlineReferences().renderEventReference!({
        kind: null,
        number: 6954,
        text: "#6954",
      }),
    ).toBeNull();
  });

  test("picks up evidence that arrives on a later poll", async () => {
    postMock
      .mockResolvedValueOnce(
        completedResponse({ analysisMarkdown: STRUCTURED_REPORT }) as never,
      )
      .mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();
    openDetails();
    expect(within(evidenceList()).getAllByRole("listitem")).toHaveLength(2);
    expect(within(evidenceList()).queryAllByRole("button")).toHaveLength(0);

    await tick(SETTLED_POLL_INTERVAL_MS);

    // Still open on the same list, now with a toggle per query.
    expect(detailsToggle()).toHaveAttribute("aria-expanded", "true");
    expect(within(evidenceList()).getAllByRole("button")).toHaveLength(2);
  });

  test("never shows evidence without the report it belongs to", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        analysisMarkdown: null,
        isAnalysisPending: true,
        evidence: EVIDENCE_ITEMS,
        references: REFERENCES,
      }) as never,
    );

    renderPanel();
    await flush();

    expect(screen.getByText("Preparing the final report")).toBeVisible();
    expect(screen.queryByLabelText("Evidence checked")).toBeNull();

    // The section still offers the run's steps, and only those.
    expect(detailsToggle()).toHaveTextContent("Investigation activity");
    openDetails();
    expect(screen.queryByRole("tablist")).toBeNull();
    expect(screen.queryByLabelText("Evidence checked")).toBeNull();
    expect(screen.getByTestId("investigation-activity")).toBeVisible();
  });

  test("drops evidence when the report disappears on a later poll", async () => {
    postMock
      .mockResolvedValueOnce(structuredResponse() as never)
      .mockResolvedValue(
        structuredResponse({ analysisMarkdown: null }) as never,
      );

    renderPanel();
    await flush();
    expect(screen.getByLabelText("Evidence checked")).toBeInTheDocument();
    expect(detailsToggle()).toHaveTextContent("Evidence and activity");

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(screen.queryByLabelText("Evidence checked")).toBeNull();
    expect(detailsToggle()).toHaveTextContent("Investigation activity");
    expect(
      screen.getByText("No investigation report was published."),
    ).toBeVisible();
  });

  test("ignores malformed evidence and references from the API", async () => {
    postMock.mockResolvedValue(
      completedResponse({
        analysisMarkdown: STRUCTURED_REPORT,
        evidence: [
          { citationId: "not-a-citation", toolName: "search_logs" },
          { citationId: "C1" },
        ] as unknown as JSONArray,
        references: [
          { kind: "incident", number: 6954, id: "javascript:alert(1)" },
        ] as unknown as JSONArray,
      }) as never,
    );

    renderPanel();
    await flush();
    openDetails();

    // Nothing valid survived, so the legacy list and plain numbers are used.
    expect(within(evidenceList()).getAllByRole("listitem")).toHaveLength(2);
    expect(within(evidenceList()).queryAllByRole("button")).toHaveLength(0);
    expect(
      lastInlineReferences().renderEventReference!({
        kind: "incident",
        number: 6954,
        text: "#6954",
      }),
    ).toBeNull();
  });

  /*
   * The report's chips are rendered by the markdown viewer, which is mocked
   * here, so render the panel's own chip renderer output and click it the
   * way a reader would.
   */
  function clickCitation(citationId: string, name: string): void {
    const chip: React.ReactElement | null =
      lastInlineReferences().renderCitation!(citationId);
    expect(chip).not.toBeNull();
    render(chip!);

    const chipButton: HTMLElement = screen.getByRole("button", { name });
    fireEvent.click(chipButton);
  }

  /*
   * The evidence sits in a section that starts collapsed, so a chip that only
   * highlighted its row would highlight something nobody can see. The chip
   * has to open the section on the Evidence tab first.
   */
  test("a citation chip opens the collapsed details and expands, scrolls to and highlights its row", async () => {
    routePosts({
      investigation: (): unknown => {
        return Promise.resolve(structuredResponse());
      },
    });

    renderPanel();
    await flush();
    expect(jest.getTimerCount()).toBe(1);
    expect(detailsToggle()).toHaveAttribute("aria-expanded", "false");
    expect(detailsBody()).not.toBeVisible();

    const chip: React.ReactElement | null =
      lastInlineReferences().renderCitation!("C2");
    expect(chip).not.toBeNull();
    render(chip!);

    const chipButton: HTMLElement = screen.getByRole("button", {
      name: "Citation C2: Logs 17:20 – 18:20 (1 shown)",
    });
    expect(chipButton).toHaveAttribute("title", "Logs 17:20 – 18:20 (1 shown)");

    fireEvent.click(chipButton);
    await flush();

    expect(detailsToggle()).toHaveAttribute("aria-expanded", "true");
    expect(detailsBody()).toBeVisible();
    expect(detailsTab(/^Evidence checked/)).toHaveAttribute(
      "aria-selected",
      "true",
    );

    const toggle: HTMLElement = within(evidenceList()).getByRole("button", {
      name: /Logs 17:20/,
    });
    expect(toggle).toBeVisible();
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveFocus();
    expect(toggle.closest("li")).toHaveAttribute("data-highlighted", "true");
    expect(scrollIntoViewMock).toHaveBeenCalledWith({
      block: "nearest",
      behavior: "smooth",
    });
    expect(evidencePosts()).toHaveLength(1);
    expect(evidencePosts()[0]!.data["citationId"]).toBe("C2");
    // The settled poll plus the single highlight timer.
    expect(jest.getTimerCount()).toBe(2);

    await tick(2000);

    expect(toggle.closest("li")).not.toHaveAttribute("data-highlighted");
    expect(jest.getTimerCount()).toBe(1);
    // The highlight fades; the section the reader was taken to stays open.
    expect(detailsToggle()).toHaveAttribute("aria-expanded", "true");
  });

  test("a citation chip switches an open section from Activity to Evidence", async () => {
    routePosts({
      investigation: (): unknown => {
        return Promise.resolve(structuredResponse());
      },
    });

    renderPanel();
    await flush();
    openDetails();
    fireEvent.click(detailsTab(/^Activity/));
    expect(screen.getByTestId("investigation-activity")).toBeVisible();
    expect(screen.queryByRole("list", { name: "Evidence checked" })).toBeNull();

    clickCitation("C1", "Citation C1: Active incidents (7 total)");
    await flush();

    expect(detailsToggle()).toHaveAttribute("aria-expanded", "true");
    expect(detailsTab(/^Evidence checked/)).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(detailsTab(/^Activity/)).toHaveAttribute("aria-selected", "false");
    expect(screen.getByTestId("investigation-activity")).not.toBeVisible();

    const toggle: HTMLElement = within(evidenceList()).getByRole("button", {
      name: /Active incidents/,
    });
    expect(toggle).toBeVisible();
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveFocus();
    expect(toggle.closest("li")).toHaveAttribute("data-highlighted", "true");
    expect(scrollIntoViewMock).toHaveBeenCalledTimes(1);
  });

  /*
   * An older API sends no structured evidence, so the report's own list is
   * shown and its rows have no toggle. The row itself takes focus, or a
   * keyboard or screen-reader user would be left on the chip.
   */
  test("a citation chip on an older report reveals and focuses its plain row", async () => {
    postMock.mockResolvedValue(
      completedResponse({ analysisMarkdown: STRUCTURED_REPORT }) as never,
    );

    renderPanel();
    await flush();
    expect(detailsToggle()).toHaveAttribute("aria-expanded", "false");

    clickCitation("C2", "Citation C2: Logs 17:20 – 18:20 (1 shown)");
    await flush();

    expect(detailsToggle()).toHaveAttribute("aria-expanded", "true");
    expect(detailsTab(/^Evidence checked/)).toHaveAttribute(
      "aria-selected",
      "true",
    );

    const row: HTMLElement = within(evidenceList())
      .getAllByRole("listitem")
      .find((item: HTMLElement): boolean => {
        return item.textContent?.includes("Logs 17:20") === true;
      })!;
    expect(row).toBeVisible();
    expect(row).toHaveFocus();
    expect(row).toHaveAttribute("data-highlighted", "true");
    expect(scrollIntoViewMock).toHaveBeenCalledTimes(1);
    // A plain row has nothing to re-run.
    expect(evidencePosts()).toHaveLength(0);
  });

  /*
   * A chip's request lives in the panel, so it outlives the evidence list
   * when the report briefly disappears between polls. When the list comes
   * back it must not replay that old request — scrolling the page and
   * stealing focus with no click behind it.
   */
  test("does not replay a chip when the evidence comes back on a later poll", async () => {
    let investigationCalls: number = 0;
    routePosts({
      investigation: (): unknown => {
        investigationCalls += 1;
        return Promise.resolve(
          investigationCalls === 2
            ? structuredResponse({ analysisMarkdown: null })
            : structuredResponse(),
        );
      },
    });

    renderPanel();
    await flush();
    clickCitation("C2", "Citation C2: Logs 17:20 – 18:20 (1 shown)");
    await flush();
    expect(scrollIntoViewMock).toHaveBeenCalledTimes(1);
    await tick(2000);

    await tick(SETTLED_POLL_INTERVAL_MS);
    expect(screen.queryByLabelText("Evidence checked")).toBeNull();
    expect(screen.getByTestId("investigation-activity")).toBeVisible();

    await tick(SETTLED_POLL_INTERVAL_MS);
    expect(investigationPostCount()).toBe(3);

    const toggle: HTMLElement = within(evidenceList()).getByRole("button", {
      name: /Logs 17:20/,
    });
    expect(toggle).toBeVisible();
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).not.toHaveFocus();
    expect(document.querySelector('[data-highlighted="true"]')).toBeNull();
    expect(scrollIntoViewMock).toHaveBeenCalledTimes(1);
    expect(evidencePosts()).toHaveLength(1);
  });

  test("a new run on the same subject starts collapsed, even after a chip opened the last one", async () => {
    let investigationCalls: number = 0;
    routePosts({
      investigation: (): unknown => {
        investigationCalls += 1;
        return Promise.resolve(
          investigationCalls === 1
            ? structuredResponse()
            : structuredResponse({ runId: NEXT_RUN_ID }),
        );
      },
    });

    renderPanel();
    await flush();
    clickCitation("C2", "Citation C2: Logs 17:20 – 18:20 (1 shown)");
    await flush();
    expect(detailsToggle()).toHaveAttribute("aria-expanded", "true");

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(investigationPostCount()).toBe(2);
    expect(detailsToggle()).toHaveAttribute("aria-expanded", "false");
    expect(detailsBody()).not.toBeVisible();

    openDetails();

    expect(
      within(evidenceList()).getByRole("button", { name: /Logs 17:20/ }),
    ).toHaveAttribute("aria-expanded", "false");
    expect(document.querySelector('[data-highlighted="true"]')).toBeNull();
    expect(scrollIntoViewMock).toHaveBeenCalledTimes(1);
  });

  test("leaves a citation that is not in the evidence as plain text", async () => {
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();

    expect(lastInlineReferences().renderCitation!("C9")).toBeNull();
    expect(lastInlineReferences().renderCitation!("C1")).not.toBeNull();
  });

  test("links a referenced incident number to that incident", async () => {
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();

    const link: React.ReactElement | null = lastInlineReferences()
      .renderEventReference!({
      kind: null,
      number: 6954,
      text: "#6954",
    });
    expect(link).not.toBeNull();
    render(link!);

    const anchor: HTMLElement = screen.getByRole("link", {
      name: "INC-6954 · Checkout pool exhausted · Resolved",
    });
    expect(anchor).toHaveTextContent("#6954");
    expect(anchor.getAttribute("href")).toMatch(
      new RegExp(`/incidents/${PRIOR_INCIDENT_ID}$`),
    );
    expect(
      lastInlineReferences().renderEventReference!({
        kind: "incident",
        number: 1,
        text: "#1",
      }),
    ).toBeNull();
  });

  test("resolves an unqualified number as an alert on an alert investigation", async () => {
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel({ subjectType: "alert", subjectId: ALERT_ID });
    await flush();

    const link: React.ReactElement | null = lastInlineReferences()
      .renderEventReference!({
      kind: null,
      number: 6954,
      text: "#6954",
    });
    render(link!);

    expect(
      screen
        .getByRole("link", { name: "#6954 · Webhook failures" })
        .getAttribute("href"),
    ).toMatch(new RegExp(`/alerts/${PRIOR_ALERT_ID}$`));
  });

  test("ignores evidence rows that resolve after navigating to another subject", async () => {
    const staleRows: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    let evidenceCalls: number = 0;
    routePosts({
      investigation: (request: EvidencePostRequest): unknown => {
        return Promise.resolve(
          request.data["alertId"]
            ? structuredResponse({ runId: NEXT_RUN_ID })
            : structuredResponse(),
        );
      },
      evidence: (): unknown => {
        evidenceCalls += 1;
        return evidenceCalls === 1
          ? staleRows.promise
          : Promise.resolve(
              evidenceRowsResponse("C1", "id | title\n9 | Alert subject rows"),
            );
      },
    });

    const view: ReturnType<typeof render> = renderPanel();
    await flush();
    openDetails();
    fireEvent.click(
      screen.getByRole("button", { name: /Active incidents \(7 total\)/ }),
    );
    await flush();
    expect(evidencePosts()).toHaveLength(1);

    view.rerender(
      <InvestigationPanel subjectType="alert" subjectId={ALERT_ID} />,
    );
    await flush();
    await resolveDeferred(
      staleRows,
      evidenceRowsResponse("C1", "id | title\n1 | Previous subject rows"),
    );

    expect(screen.queryByText(/Previous subject rows/)).toBeNull();
    // The new subject's details start collapsed like any other.
    openDetails();
    const toggle: HTMLElement = screen.getByRole("button", {
      name: /Active incidents \(7 total\)/,
    });
    expect(toggle).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(toggle);
    await flush();

    expect(screen.getByText(/Alert subject rows/)).toBeVisible();
    expect(screen.queryByText(/Previous subject rows/)).toBeNull();
    expect(evidencePosts()[1]!.data).toEqual({
      subjectType: "alert",
      subjectId: ALERT_ID.toString(),
      investigationRunId: NEXT_RUN_ID,
      citationId: "C1",
    });
  });

  test("renders a hostile report only through the safe viewer", async () => {
    const hostile: string = [
      '**Summary** — <img src=x onerror="window.__panelPwned = true"> [click](https://evil.example)',
      "",
      "**Most likely root cause** — ![pixel](https://evil.example/p.png) [C1]",
      "",
      "[C1]: https://evil.example/exfil",
    ].join("\n");
    postMock.mockResolvedValue(
      structuredResponse({ analysisMarkdown: hostile }) as never,
    );

    const { container } = renderPanel();
    await flush();

    expect(allMarkdownProps().length).toBeGreaterThan(0);
    for (const props of allMarkdownProps()) {
      expect(props.safeMode).toBe(true);
    }
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("a")).toBeNull();
    expect(
      (window as unknown as { __panelPwned?: boolean }).__panelPwned,
    ).toBeUndefined();
  });

  /*
   * Collapsed, the header answers "what did it do, and did it touch
   * anything?". What the run cost and which model wrote the report are for
   * the reader who opens the details, and the verify-first note belongs on
   * the report it qualifies.
   */
  test("names the model and its tokens inside the details, not in the collapsed header", async () => {
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();

    const usage: HTMLElement = screen.getByLabelText("Investigation usage");
    expect(usage).toBeVisible();
    expect(usage).toHaveTextContent("2 telemetry queries");
    expect(usage).not.toHaveTextContent("tokens");
    expect(usage).not.toHaveTextContent("gpt-5");

    const cost: HTMLElement = screen.getByLabelText("Model and tokens");
    expect(detailsBody()).toContainElement(cost);
    expect(cost).not.toBeVisible();
    expect(cost).toHaveTextContent("1,234 tokens");
    expect(cost).toHaveTextContent("Model gpt-5");
    // Counts and the guarantee are already in the header; no repeats.
    expect(cost).not.toHaveTextContent("telemetry");
    expect(cost).not.toHaveTextContent("Read-only");

    openDetails();

    expect(screen.getByRole("list", { name: "Model and tokens" })).toBe(cost);
    expect(cost).toBeVisible();
    expect(screen.getByLabelText("Investigation report")).toHaveTextContent(
      "AI-generated first pass — verify before acting.",
    );
  });

  test("does not ask to verify a report that does not exist", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Error,
          errorMessage: "The provider timed out.",
          toolCallCount: 3,
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    const usage: HTMLElement = screen.getByLabelText("Investigation usage");
    expect(usage).toHaveTextContent("3 telemetry queries");
    expect(usage).not.toHaveTextContent("Model");
    expect(screen.queryByText(/verify before acting/)).toBeNull();
    expect(screen.queryByLabelText("Model and tokens")).toBeNull();
  });

  test("titles the rating with a heading instead of icon-in-paragraph", async () => {
    postMock.mockResolvedValue(completedResponse() as never);

    const { container } = renderPanel();
    await flush();

    expect(
      screen.getByRole("heading", { name: "Was this analysis correct?" }),
    ).toBeVisible();
    // Acting on it is the Remediation step's: no block of the report's own.
    expect(
      screen.queryByRole("heading", { name: "Act on this investigation" }),
    ).toBeNull();
    expect(container.querySelectorAll("p div")).toHaveLength(0);
  });
});

/*
 * "Evidence checked", "Investigation activity" and the usage strip used to be
 * three stacked boxes under the report. They are now one section that starts
 * collapsed: the report is the answer, this is its working. Collapsed, it
 * still has to say what the run did and that it changed nothing, because a
 * responder asks that before trusting the report at all.
 */
describe("InvestigationPanel run details", () => {
  function tabNames(): Array<string> {
    return within(
      screen.getByRole("tablist", { name: "Investigation details" }),
    )
      .getAllByRole("tab")
      .map((tab: HTMLElement): string => {
        return tab.textContent || "";
      });
  }

  test("starts collapsed and still says what the run did in its header", async () => {
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();

    const section: HTMLElement = screen.getByRole("region", {
      name: "Evidence and activity",
    });
    expect(section).toBe(runDetails());

    /*
     * The toggle is named by the title alone: the usage line beside it is
     * not part of the button, so a screen reader hears a short name.
     */
    const toggle: HTMLElement = within(section).getByRole("button", {
      name: "Evidence and activity",
    });
    expect(toggle).toBe(detailsToggle());
    expect(
      within(section).getByRole("heading", {
        level: 3,
        name: "Evidence and activity",
      }),
    ).toContainElement(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(detailsBody()).not.toBeVisible();
    expect(section).toContainElement(detailsBody());
    expect(screen.queryByRole("tablist")).toBeNull();
    expect(screen.queryByRole("list", { name: "Evidence checked" })).toBeNull();
    expect(screen.getByTestId("investigation-activity")).not.toBeVisible();

    const usage: HTMLElement = within(section).getByRole("list", {
      name: "Investigation usage",
    });
    expect(usage).toBeVisible();
    expect(
      within(usage)
        .getAllByRole("listitem")
        .map((item: HTMLElement): string => {
          return item.textContent || "";
        }),
    ).toEqual([
      "2 telemetry queries",
      "1 step",
      "Read-only — nothing in your systems was changed",
    ]);
  });

  /*
   * The run's tool-call count also includes calls that failed and never
   * became evidence. Inside a section whose Evidence tab lists the queries,
   * the header has to count the same queries, or the two numbers a reader
   * sees side by side disagree. Without evidence the run's own count is all
   * there is.
   */
  test("counts the queries the Evidence tab lists, not the run's raw call count", async () => {
    postMock
      .mockResolvedValueOnce(structuredResponse({ toolCallCount: 3 }) as never)
      .mockResolvedValue(
        structuredResponse({ toolCallCount: 3, evidence: [] }) as never,
      );

    renderPanel();
    await flush();

    expect(screen.getByLabelText("Investigation usage")).toHaveTextContent(
      "2 telemetry queries",
    );
    openDetails();
    expect(detailsTab(/^Evidence checked/)).toHaveTextContent(
      "Evidence checked2",
    );

    /*
     * An older API: the report's own list still names the queries, so the
     * header follows it rather than the raw call count.
     */
    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(within(evidenceList()).queryAllByRole("button")).toHaveLength(0);
    expect(screen.getByLabelText("Investigation usage")).toHaveTextContent(
      "2 telemetry queries",
    );
  });

  test("falls back to the run's call count when there is no evidence at all", async () => {
    postMock.mockResolvedValue(
      completedResponse({ toolCallCount: 3 }) as never,
    );

    renderPanel();
    await flush();

    expect(detailsToggle()).toHaveTextContent("Investigation activity");
    expect(screen.getByLabelText("Investigation usage")).toHaveTextContent(
      "3 telemetry queries",
    );
  });

  test("opening reveals the tabs and the evidence list, and closing hides them again", async () => {
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();
    openDetails();

    expect(detailsBody()).toBeVisible();
    expect(tabNames()).toEqual(["Evidence checked2", "Activity1"]);

    const evidenceTab: HTMLElement = detailsTab(/^Evidence checked/);
    expect(evidenceTab).toHaveAttribute("aria-selected", "true");
    expect(evidenceTab).toHaveAttribute("tabindex", "0");
    expect(detailsTab(/^Activity/)).toHaveAttribute("aria-selected", "false");
    expect(detailsTab(/^Activity/)).toHaveAttribute("tabindex", "-1");

    // Only the selected panel is reachable, and it is named by its tab.
    const panel: HTMLElement = screen.getByRole("tabpanel");
    expect(panel).toBe(
      screen.getByRole("tabpanel", { name: /^Evidence checked/ }),
    );
    expect(evidenceTab).toHaveAttribute("aria-controls", panel.id);
    expect(panel).toHaveAttribute("tabindex", "0");
    expect(panel).toContainElement(evidenceList());
    expect(
      within(evidenceList()).getByRole("button", { name: /Active incidents/ }),
    ).toBeVisible();
    expect(
      within(evidenceList()).getByRole("button", { name: /Logs 17:20/ }),
    ).toBeVisible();
    expect(screen.getByTestId("investigation-activity")).not.toBeVisible();

    fireEvent.click(detailsToggle());

    expect(detailsToggle()).toHaveAttribute("aria-expanded", "false");
    expect(detailsBody()).not.toBeVisible();
    expect(screen.queryByRole("tablist")).toBeNull();
    expect(screen.queryByRole("tabpanel")).toBeNull();
    expect(screen.queryByRole("list", { name: "Evidence checked" })).toBeNull();
    // The header's summary does not depend on the body being open.
    expect(screen.getByLabelText("Investigation usage")).toBeVisible();
  });

  test("switches between the evidence and activity tabs", async () => {
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();
    openDetails();

    fireEvent.click(detailsTab(/^Activity/));

    expect(detailsTab(/^Activity/)).toHaveAttribute("aria-selected", "true");
    expect(detailsTab(/^Evidence checked/)).toHaveAttribute(
      "aria-selected",
      "false",
    );
    const activityPanel: HTMLElement = screen.getByRole("tabpanel", {
      name: /^Activity/,
    });
    expect(activityPanel).toContainElement(
      screen.getByTestId("investigation-activity"),
    );
    expect(screen.getByTestId("investigation-activity")).toBeVisible();
    expect(screen.queryByRole("list", { name: "Evidence checked" })).toBeNull();

    // The footer belongs to the body, not to one tab.
    expect(
      screen.getByRole("list", { name: "Model and tokens" }),
    ).toBeVisible();

    fireEvent.click(detailsTab(/^Evidence checked/));

    expect(evidenceList()).toBeVisible();
    expect(screen.getByTestId("investigation-activity")).not.toBeVisible();
  });

  /*
   * The old disclosure advertised the raw event count and showed only the
   * last ten steps. Several event types only close a step, so the count the
   * reader sees has to be the steps the feed draws — and a finished run is
   * short enough to show its whole trail.
   */
  test("counts the steps the feed draws and shows the whole finished trail", async () => {
    const events: JSONArray = [];

    for (let index: number = 0; index < 24; index++) {
      events.push({
        _id: `55555555-5555-4555-8555-${String(index).padStart(12, "0")}`,
        sequence: index + 1,
        eventType:
          index % 2 === 0
            ? AIRunEventType.ToolCallStarted
            : AIRunEventType.ToolCallCompleted,
        toolName: "search_logs",
        createdAt: new Date("2026-08-07T10:00:00.000Z"),
      });
    }

    countActivityStepsMock.mockReturnValue(12);
    postMock.mockResolvedValue(structuredResponse({ events }) as never);

    renderPanel();
    await flush();

    const usage: HTMLElement = screen.getByLabelText("Investigation usage");
    expect(usage).toHaveTextContent("12 steps");
    expect(usage).not.toHaveTextContent("24");

    openDetails();

    expect(tabNames()).toEqual(["Evidence checked2", "Activity12"]);
    expect(lastActivityProps().events).toHaveLength(24);
    expect(lastActivityProps()).toEqual(
      expect.objectContaining({
        hideChrome: true,
        showLiveIndicator: false,
        maxVisibleSteps: 12,
      }),
    );
  });

  /*
   * Evidence can land on a later poll than the report. A reader who opened
   * the section onto the activity is reading it; the arriving evidence adds
   * a tab beside it rather than yanking the view to the new first tab.
   */
  test("keeps a reader on the activity when evidence arrives after they opened it", async () => {
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();
    openDetails();

    expect(detailsToggle()).toHaveTextContent("Investigation activity");
    expect(screen.queryByRole("tablist")).toBeNull();
    expect(screen.getByTestId("investigation-activity")).toBeVisible();

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(detailsToggle()).toHaveTextContent("Evidence and activity");
    expect(detailsToggle()).toHaveAttribute("aria-expanded", "true");
    expect(tabNames()).toEqual(["Evidence checked2", "Activity1"]);
    expect(detailsTab(/^Activity/)).toHaveAttribute("aria-selected", "true");
    expect(detailsTab(/^Evidence checked/)).toHaveAttribute(
      "aria-selected",
      "false",
    );
    expect(screen.getByTestId("investigation-activity")).toBeVisible();
    expect(screen.queryByRole("list", { name: "Evidence checked" })).toBeNull();
  });

  /*
   * The counterpart: nobody has looked yet, so there is nothing to keep, and
   * the section opens on the evidence like any report that has some.
   */
  test("opens on the evidence when it arrived before the reader looked", async () => {
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS);
    openDetails();

    expect(detailsTab(/^Evidence checked/)).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(evidenceList()).toBeVisible();
  });
});

describe("InvestigationPanel report summary callback", () => {
  function nonNullCalls(callback: MockFunction): Array<unknown> {
    return callback.mock.calls
      .map((call: Array<unknown>): unknown => {
        return call[0];
      })
      .filter((value: unknown): boolean => {
        return value !== null;
      });
  }

  test("reports the TL;DR of a completed report", async () => {
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(
      structuredResponse({ analysisTldr: TLDR }) as never,
    );

    renderPanel({ onReportSummaryChange });
    await flush();

    expect(onReportSummaryChange).toHaveBeenLastCalledWith(TLDR);
    expect(nonNullCalls(onReportSummaryChange)).toEqual([TLDR]);
  });

  test("falls back to the report's Summary as plain text without a TL;DR", async () => {
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel({ onReportSummaryChange });
    await flush();

    expect(onReportSummaryChange).toHaveBeenLastCalledWith(REPORT_SUMMARY);
  });

  test("bounds a long Summary", async () => {
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(
      completedResponse({
        analysisMarkdown: `**Summary** — ${"pool exhausted ".repeat(60)}\n\n**Root cause** — a deploy.`,
      }) as never,
    );

    renderPanel({ onReportSummaryChange });
    await flush();

    const summary: string = nonNullCalls(onReportSummaryChange)[0] as string;
    // Bounded by the analysisTldr column; the header clamps it on screen.
    expect(summary.length).toBeLessThanOrEqual(500);
    expect(summary.length).toBeGreaterThan(280);
    expect(summary.endsWith("…")).toBe(true);
  });

  test("reports a TL;DR at the server's 320-character cap whole", async () => {
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    const longTldr: string =
      "checkout-api release 2026.09.14-2 restarted at 17:52:04 with DB_POOL_MAX=10 instead of 40, so requests waited up to 2s in pg.pool.connect for an orders-db connection and p95 latency rose from ~310 ms to 2.35 s (db.client.connections.usage pinned at 10/10). Rolling back to 2026.09.14-1 cleared it, as in #1017 and #1029.";

    expect(longTldr).toHaveLength(320);
    postMock.mockResolvedValue(
      structuredResponse({ analysisTldr: longTldr }) as never,
    );

    renderPanel({ onReportSummaryChange });
    await flush();

    expect(nonNullCalls(onReportSummaryChange)).toEqual([longTldr]);
  });

  test("reports null when a report has neither a TL;DR nor a Summary", async () => {
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(completedResponse() as never);

    renderPanel({ onReportSummaryChange });
    await flush();

    expect(onReportSummaryChange).toHaveBeenCalledWith(null);
    expect(nonNullCalls(onReportSummaryChange)).toEqual([]);
  });

  test("reports null while the run is active or the report is pending", async () => {
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    postMock
      .mockResolvedValueOnce(
        successfulResponse(
          investigationPayload({
            status: AIRunStatus.Running,
            analysisTldr: TLDR,
          }),
        ) as never,
      )
      .mockResolvedValueOnce(
        completedResponse({
          analysisMarkdown: null,
          analysisTldr: TLDR,
          isAnalysisPending: true,
        }) as never,
      )
      .mockResolvedValue(structuredResponse({ analysisTldr: TLDR }) as never);

    renderPanel({ onReportSummaryChange });
    await flush();
    await advanceFastPolls();

    expect(nonNullCalls(onReportSummaryChange)).toEqual([]);

    await advanceFastPolls();

    expect(onReportSummaryChange).toHaveBeenLastCalledWith(TLDR);
  });

  test("does not repeat an unchanged summary across polls", async () => {
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(
      structuredResponse({ analysisTldr: TLDR }) as never,
    );

    renderPanel({ onReportSummaryChange });
    await flush();
    const callsAfterLoad: number = onReportSummaryChange.mock.calls.length;

    await tick(SETTLED_POLL_INTERVAL_MS);
    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(investigationPostCount()).toBe(3);
    expect(onReportSummaryChange).toHaveBeenCalledTimes(callsAfterLoad);
  });

  test("reports null the moment the subject changes, then the new summary", async () => {
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    const nextSubject: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    const nextTldr: string = "The webhook signer rotated its key.";
    postMock
      .mockResolvedValueOnce(
        structuredResponse({ analysisTldr: TLDR }) as never,
      )
      .mockReturnValueOnce(nextSubject.promise as never);

    const view: ReturnType<typeof render> = renderPanel({
      onReportSummaryChange,
    });
    await flush();
    expect(onReportSummaryChange).toHaveBeenLastCalledWith(TLDR);

    view.rerender(
      <InvestigationPanel
        subjectType="alert"
        subjectId={ALERT_ID}
        onReportSummaryChange={onReportSummaryChange}
      />,
    );
    await flush();

    expect(onReportSummaryChange).toHaveBeenLastCalledWith(null);

    await resolveDeferred(
      nextSubject,
      structuredResponse({ runId: NEXT_RUN_ID, analysisTldr: nextTldr }),
    );

    expect(onReportSummaryChange).toHaveBeenLastCalledWith(nextTldr);
  });

  test("reports null when the report disappears", async () => {
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    postMock
      .mockResolvedValueOnce(
        structuredResponse({ analysisTldr: TLDR }) as never,
      )
      .mockResolvedValue(
        structuredResponse({
          analysisMarkdown: null,
          analysisTldr: TLDR,
        }) as never,
      );

    renderPanel({ onReportSummaryChange });
    await flush();
    expect(onReportSummaryChange).toHaveBeenLastCalledWith(TLDR);

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(onReportSummaryChange).toHaveBeenLastCalledWith(null);
  });

  test("uses the latest callback without re-reporting", async () => {
    const first: MockFunction = getJestMockFunction();
    const second: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(
      structuredResponse({ analysisTldr: TLDR }) as never,
    );

    const view: ReturnType<typeof render> = renderPanel({
      onReportSummaryChange: first,
    });
    await flush();
    expect(first).toHaveBeenLastCalledWith(TLDR);

    view.rerender(
      <InvestigationPanel
        subjectType="incident"
        subjectId={INCIDENT_ID}
        onReportSummaryChange={second}
      />,
    );
    await flush();
    expect(second).not.toHaveBeenCalled();

    postMock.mockResolvedValue(
      structuredResponse({ analysisTldr: "A newer summary." }) as never,
    );
    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(second).toHaveBeenLastCalledWith("A newer summary.");
  });
});

/*
 * The header shows a responder's verdict next to the report's summary, so the
 * panel reports it on the summary's terms: once per change, null until a
 * report is on screen, and afresh for every subject.
 */
describe("InvestigationPanel verdict callback", () => {
  function reportedVerdicts(callback: MockFunction): Array<unknown> {
    return callback.mock.calls.map((call: Array<unknown>): unknown => {
      return call[0];
    });
  }

  function nonNullVerdicts(callback: MockFunction): Array<unknown> {
    return reportedVerdicts(callback).filter((value: unknown): boolean => {
      return value !== null;
    });
  }

  test.each(Object.values(AIRunHumanVerdict))(
    "reports a %s verdict saved with the completed report",
    async (verdict: AIRunHumanVerdict) => {
      const onVerdictChange: MockFunction = getJestMockFunction();
      postMock.mockResolvedValue(
        structuredResponse({ humanVerdict: verdict }) as never,
      );

      renderPanel({ onVerdictChange });
      await flush();

      expect(onVerdictChange).toHaveBeenLastCalledWith(verdict);
      expect(nonNullVerdicts(onVerdictChange)).toEqual([verdict]);
    },
  );

  test("reports null for a report nobody has rated", async () => {
    const onVerdictChange: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel({ onVerdictChange });
    await flush();

    expect(onVerdictChange).toHaveBeenCalledWith(null);
    expect(nonNullVerdicts(onVerdictChange)).toEqual([]);
  });

  test("reports no verdict it cannot name", async () => {
    const onVerdictChange: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(
      structuredResponse({ humanVerdict: "Edited" }) as never,
    );

    renderPanel({ onVerdictChange });
    await flush();

    expect(nonNullVerdicts(onVerdictChange)).toEqual([]);
  });

  test.each([
    [
      "while a new run is in flight",
      (): ApiResponse => {
        return successfulResponse(
          investigationPayload({
            status: AIRunStatus.Running,
            humanVerdict: AIRunHumanVerdict.Confirmed,
          }),
        );
      },
    ],
    [
      "while the report is still being prepared",
      (): ApiResponse => {
        return completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: true,
          humanVerdict: AIRunHumanVerdict.Confirmed,
        });
      },
    ],
  ])(
    "reports no verdict %s",
    async (_label: string, response: () => ApiResponse) => {
      const onVerdictChange: MockFunction = getJestMockFunction();
      postMock.mockResolvedValue(response() as never);

      renderPanel({ onVerdictChange });
      await flush();

      expect(nonNullVerdicts(onVerdictChange)).toEqual([]);
    },
  );

  test("reports a rating the moment it is made, and a changed one", async () => {
    const onVerdictChange: MockFunction = getJestMockFunction();
    postMock
      .mockResolvedValueOnce(structuredResponse() as never)
      .mockResolvedValueOnce(successfulResponse({}) as never)
      .mockResolvedValueOnce(successfulResponse({}) as never);

    renderPanel({ onVerdictChange });
    await flush();
    expect(nonNullVerdicts(onVerdictChange)).toEqual([]);

    fireEvent.click(screen.getByRole("button", { name: "Confirmed" }));
    // Optimistic, like the panel's own pill: before the save resolves.
    expect(onVerdictChange).toHaveBeenLastCalledWith(
      AIRunHumanVerdict.Confirmed,
    );
    await flush();

    fireEvent.click(screen.getByRole("button", { name: "Change" }));
    fireEvent.click(screen.getByRole("button", { name: "Rejected" }));
    await flush();

    expect(nonNullVerdicts(onVerdictChange)).toEqual([
      AIRunHumanVerdict.Confirmed,
      AIRunHumanVerdict.Rejected,
    ]);
    expect(onVerdictChange).toHaveBeenLastCalledWith(
      AIRunHumanVerdict.Rejected,
    );
  });

  test("takes a rating back out when the save fails", async () => {
    const onVerdictChange: MockFunction = getJestMockFunction();
    postMock
      .mockResolvedValueOnce(structuredResponse() as never)
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          500,
          { message: "Verdict storage is unavailable." },
          {},
        ) as never,
      );

    renderPanel({ onVerdictChange });
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Rejected" }));
    await flush();

    expect(screen.getByRole("alert")).toHaveTextContent(
      "Could not save your verdict",
    );
    expect(nonNullVerdicts(onVerdictChange)).toEqual([
      AIRunHumanVerdict.Rejected,
    ]);
    expect(onVerdictChange).toHaveBeenLastCalledWith(null);
  });

  test("a poll started before a rating saved cannot flip the reported verdict", async () => {
    const onVerdictChange: MockFunction = getJestMockFunction();
    const stalePoll: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(structuredResponse() as never)
      .mockReturnValueOnce(stalePoll.promise as never)
      .mockResolvedValueOnce(successfulResponse({}) as never);

    renderPanel({ onVerdictChange });
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS);
    expect(postMock).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByRole("button", { name: "Confirmed" }));
    await flush();
    const callsAfterRating: number = onVerdictChange.mock.calls.length;

    await resolveDeferred(
      stalePoll,
      structuredResponse({ humanVerdict: null }),
    );

    expect(onVerdictChange).toHaveBeenCalledTimes(callsAfterRating);
    expect(onVerdictChange).toHaveBeenLastCalledWith(
      AIRunHumanVerdict.Confirmed,
    );
  });

  test("follows a verdict another responder saves", async () => {
    const onVerdictChange: MockFunction = getJestMockFunction();
    postMock
      .mockResolvedValueOnce(structuredResponse() as never)
      .mockResolvedValue(
        structuredResponse({
          humanVerdict: AIRunHumanVerdict.Rejected,
        }) as never,
      );

    renderPanel({ onVerdictChange });
    await flush();
    expect(nonNullVerdicts(onVerdictChange)).toEqual([]);

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(onVerdictChange).toHaveBeenLastCalledWith(
      AIRunHumanVerdict.Rejected,
    );
  });

  test("does not repeat an unchanged verdict across polls", async () => {
    const onVerdictChange: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(
      structuredResponse({
        humanVerdict: AIRunHumanVerdict.Confirmed,
      }) as never,
    );

    renderPanel({ onVerdictChange });
    await flush();
    const callsAfterLoad: number = onVerdictChange.mock.calls.length;

    await tick(SETTLED_POLL_INTERVAL_MS);
    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(investigationPostCount()).toBe(3);
    expect(onVerdictChange).toHaveBeenCalledTimes(callsAfterLoad);
    expect(nonNullVerdicts(onVerdictChange)).toEqual([
      AIRunHumanVerdict.Confirmed,
    ]);
  });

  test("drops the verdict when a new run starts", async () => {
    const onVerdictChange: MockFunction = getJestMockFunction();
    postMock
      .mockResolvedValueOnce(
        structuredResponse({
          humanVerdict: AIRunHumanVerdict.Confirmed,
        }) as never,
      )
      .mockResolvedValue(
        successfulResponse(
          investigationPayload({
            status: AIRunStatus.Queued,
            runId: NEXT_RUN_ID,
          }),
        ) as never,
      );

    renderPanel({ onVerdictChange });
    await flush();
    expect(onVerdictChange).toHaveBeenLastCalledWith(
      AIRunHumanVerdict.Confirmed,
    );

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(onVerdictChange).toHaveBeenLastCalledWith(null);
  });

  test("reports null the moment the subject changes, then the new verdict", async () => {
    const onVerdictChange: MockFunction = getJestMockFunction();
    const nextSubject: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(
        structuredResponse({
          humanVerdict: AIRunHumanVerdict.Confirmed,
        }) as never,
      )
      .mockReturnValueOnce(nextSubject.promise as never);

    const view: ReturnType<typeof render> = renderPanel({ onVerdictChange });
    await flush();
    expect(onVerdictChange).toHaveBeenLastCalledWith(
      AIRunHumanVerdict.Confirmed,
    );

    view.rerender(
      <InvestigationPanel
        subjectType="alert"
        subjectId={ALERT_ID}
        onVerdictChange={onVerdictChange}
      />,
    );
    await flush();

    // Before the alert's report arrives, and without a stale confirmation.
    expect(onVerdictChange).toHaveBeenLastCalledWith(null);

    await resolveDeferred(
      nextSubject,
      structuredResponse({
        runId: NEXT_RUN_ID,
        humanVerdict: AIRunHumanVerdict.Rejected,
      }),
    );

    expect(onVerdictChange).toHaveBeenLastCalledWith(
      AIRunHumanVerdict.Rejected,
    );
    expect(nonNullVerdicts(onVerdictChange)).toEqual([
      AIRunHumanVerdict.Confirmed,
      AIRunHumanVerdict.Rejected,
    ]);
  });

  test("uses the latest callback without re-reporting", async () => {
    const first: MockFunction = getJestMockFunction();
    const second: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(
      structuredResponse({
        humanVerdict: AIRunHumanVerdict.Confirmed,
      }) as never,
    );

    const view: ReturnType<typeof render> = renderPanel({
      onVerdictChange: first,
    });
    await flush();
    expect(first).toHaveBeenLastCalledWith(AIRunHumanVerdict.Confirmed);
    const firstCallCount: number = first.mock.calls.length;

    view.rerender(
      <InvestigationPanel
        subjectType="incident"
        subjectId={INCIDENT_ID}
        onVerdictChange={second}
      />,
    );
    await flush();
    expect(second).not.toHaveBeenCalled();

    postMock.mockResolvedValue(
      structuredResponse({ humanVerdict: AIRunHumanVerdict.Rejected }) as never,
    );
    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(reportedVerdicts(second)).toEqual([AIRunHumanVerdict.Rejected]);
    expect(first).toHaveBeenCalledTimes(firstCallCount);
  });
});

/*
 * #12512: the card mounts when "Telemetry & AI" is first opened. Until then
 * the page's own read (InvestigationHeaderReader) put the status, summary
 * and verdict in the header, so the card hands on nothing before its first
 * read - the header is not cleared for the moment the card takes to read the
 * same - and from then on reports as it always did.
 */
describe("InvestigationPanel takes the header over from the page's read", () => {
  test("hands the header nothing until its first read is answered, then what it read", async () => {
    const onStatusChange: MockFunction = getJestMockFunction();
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    const onVerdictChange: MockFunction = getJestMockFunction();
    const firstRead: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock.mockReturnValueOnce(firstRead.promise as never);

    renderPanel({ onStatusChange, onReportSummaryChange, onVerdictChange });
    await flush();

    expect(postMock).toHaveBeenCalledTimes(1);
    expect(onStatusChange).not.toHaveBeenCalled();
    expect(onReportSummaryChange).not.toHaveBeenCalled();
    expect(onVerdictChange).not.toHaveBeenCalled();

    await resolveDeferred(
      firstRead,
      structuredResponse({
        analysisTldr: TLDR,
        humanVerdict: AIRunHumanVerdict.Confirmed,
      }),
    );

    expect(onStatusChange.mock.calls).toEqual([[AIRunStatus.Completed]]);
    expect(onReportSummaryChange.mock.calls).toEqual([[TLDR]]);
    expect(onVerdictChange.mock.calls).toEqual([[AIRunHumanVerdict.Confirmed]]);
  });

  test("a first read that finds no report hands on that there is none", async () => {
    const onReportSummaryChange: MockFunction = getJestMockFunction();
    const onVerdictChange: MockFunction = getJestMockFunction();
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({ status: AIRunStatus.Running }),
      ) as never,
    );

    renderPanel({ onReportSummaryChange, onVerdictChange });
    await flush();

    expect(onReportSummaryChange.mock.calls).toEqual([[null]]);
    expect(onVerdictChange.mock.calls).toEqual([[null]]);
  });

  test("tells the page its report is out with the run's id, once per run", async () => {
    const onAnalysisAvailable: MockFunction = getJestMockFunction();
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockResolvedValueOnce(completedResponse() as never)
      .mockResolvedValue(completedResponse({ runId: NEXT_RUN_ID }) as never);

    renderPanel({ onAnalysisAvailable });
    await flush();
    await tick(SETTLED_POLL_INTERVAL_MS);
    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(onAnalysisAvailable.mock.calls).toEqual([[RUN_ID], [NEXT_RUN_ID]]);
  });
});

/*
 * A completed investigation used to stack a tinted summary box, a report box
 * with an amber callout inside it, a details box and an actions box inside
 * the card: a card inside a card inside a card. Every state is now the card
 * and plain content inside it, spaced apart and split by at most a hairline,
 * with the state named once, in the header's neutral pill.
 */
describe("InvestigationPanel as one flat card", () => {
  const CLUSTER_ID: string = "0193c0de-1111-4aaa-8bbb-000000000001";
  const OTHER_CLUSTER_ID: string = "0193c0de-2222-4aaa-8bbb-000000000002";

  const clusterAccess: JSONArray = [
    {
      clusterId: CLUSTER_ID,
      clusterName: "prod-east",
      isInvestigationReady: true,
      isRemediationReady: true,
      remediationMode: "RequireApproval",
      gaps: [],
      evaluatedAt: COMPLETED_AT,
    },
    {
      clusterId: OTHER_CLUSTER_ID,
      clusterName: "staging-west",
      isInvestigationReady: false,
      isRemediationReady: false,
      remediationMode: "Disabled",
      gaps: [
        {
          code: "investigation_disabled",
          title: "Investigation is off",
          description: "AI may not run kubectl on this cluster.",
          nextStep: "Turn on 'Investigate with kubectl'.",
          blocks: "investigation",
        },
      ],
      evaluatedAt: COMPLETED_AT,
    },
  ];

  const structuredMarkdown: string = [
    "**Summary** — the connection pool ran dry after the 18:00 deploy [C1].",
    "",
    "**Most likely root cause** — the deploy halved the pool size [C1].",
    "",
    "**Suggested next steps**",
    "- Roll back the deploy",
  ].join("\n");

  const evidenceItems: JSONArray = [
    {
      citationId: "C1",
      toolName: "search_logs",
      label: "Logs 17:20 – 18:20 (1 shown)",
      rowCount: 1,
      queryArguments: { bodySearchText: "pool timeout" },
      executedAt: "2026-08-07T11:59:00.000Z",
      canLoadRows: true,
    },
  ];

  function withClusters(response: ApiResponse): ApiResponse {
    return { data: { ...response.data, clusterAccess } };
  }

  function fullReportResponse(): ApiResponse {
    return withClusters(
      completedResponse({
        analysisMarkdown: structuredMarkdown,
        analysisTldr: TLDR,
        evidence: evidenceItems,
      }),
    );
  }

  /*
   * Classes that turn an element into a panel of its own: a large rounded
   * frame, a shadow, a gradient or a tinted wash. Controls (buttons, links,
   * tabs and the verdict's two-answer group) are drawn as controls and are
   * left out.
   */
  const PANEL_CLASS: RegExp =
    /^(rounded-xl|rounded-2xl|shadow|shadow-(sm|md|lg)|bg-gradient-to-[a-z]+|bg-(indigo|amber|emerald|red|green|rose|violet)-50(\/\d+)?|bg-gray-50(\/\d+)?)$/;
  /*
   * The steps' numbered marks and status pills (AiCardStep) are a mark and
   * a pill on each step's title line, not panels.
   */
  const CONTROL_SELECTOR: string =
    "button, a, [role='tab'], [role='group'], [data-testid='investigation-markdown'], [data-testid$='-mark'], [data-testid$='-status']";

  function classTokens(element: Element): Array<string> {
    return (element.getAttribute("class") || "").split(/\s+/);
  }

  function panelsInsideTheCard(): Array<string> {
    const region: HTMLElement = screen.getByRole("region", {
      name: "OneUptime AI",
    });

    return Array.from(region.querySelectorAll("*"))
      .filter((element: Element): boolean => {
        if (element.closest(CONTROL_SELECTOR)) {
          return false;
        }

        const tokens: Array<string> = classTokens(element);
        const isFramedBox: boolean =
          tokens.includes("border") &&
          tokens.some((token: string): boolean => {
            return token.startsWith("rounded");
          });

        return (
          isFramedBox ||
          tokens.some((token: string): boolean => {
            return PANEL_CLASS.test(token);
          })
        );
      })
      .map((element: Element): string => {
        return `<${element.tagName.toLowerCase()} class="${element.getAttribute("class")}">`;
      });
  }

  const STATES: Array<[string, () => ApiResponse]> = [
    [
      "a completed report with a TL;DR, evidence and cluster access",
      fullReportResponse,
    ],
    [
      "a running investigation",
      (): ApiResponse => {
        return withClusters(
          successfulResponse(
            investigationPayload({
              status: AIRunStatus.Running,
              events: [activityEvent],
            }),
          ),
        );
      },
    ],
    [
      "a queued investigation",
      (): ApiResponse => {
        return successfulResponse(
          investigationPayload({ status: AIRunStatus.Queued }),
        );
      },
    ],
    [
      "a run that stopped with an error",
      (): ApiResponse => {
        return withClusters(
          successfulResponse(
            investigationPayload({
              status: AIRunStatus.Error,
              errorMessage: "The model provider timed out.",
              events: [activityEvent],
              toolCallCount: 3,
              totalTokens: 900,
            }),
          ),
        );
      },
    ],
    [
      "a report that is still being prepared",
      (): ApiResponse => {
        return completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: true,
        });
      },
    ],
    [
      "a run that finished without a report",
      (): ApiResponse => {
        return completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: false,
        });
      },
    ],
  ];

  test.each(STATES)(
    "draws %s as one card with no panel inside it",
    async (_state: string, response: () => ApiResponse) => {
      postMock.mockResolvedValue(response() as never);

      renderPanel();
      await flush();

      expect(screen.getAllByTestId("card")).toHaveLength(1);
      expect(panelsInsideTheCard()).toEqual([]);
    },
  );

  test("still draws no panel once the details and an evidence row are open", async () => {
    routePosts({
      investigation: (): unknown => {
        return Promise.resolve(fullReportResponse());
      },
      evidence: (): unknown => {
        return Promise.resolve(
          evidenceRowsResponse("C1", "18:01 ERROR pool timeout"),
        );
      },
    });

    renderPanel();
    await flush();

    openDetails();
    fireEvent.click(
      within(evidenceList()).getByRole("button", { name: /Logs 17:20/ }),
    );
    await flush();

    expect(screen.getByText("18:01 ERROR pool timeout")).toBeVisible();
    expect(panelsInsideTheCard()).toEqual([]);
  });

  test.each([
    [
      "Investigating…",
      "live",
      (): ApiResponse => {
        return successfulResponse(
          investigationPayload({ status: AIRunStatus.Running }),
        );
      },
    ],
    [
      "Queued",
      "live",
      (): ApiResponse => {
        return successfulResponse(
          investigationPayload({ status: AIRunStatus.Queued }),
        );
      },
    ],
    [
      "Preparing report…",
      "live",
      (): ApiResponse => {
        return completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: true,
        });
      },
    ],
    [
      "Completed",
      "done",
      (): ApiResponse => {
        return completedResponse();
      },
    ],
    [
      "No report",
      "attention",
      (): ApiResponse => {
        return completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: false,
        });
      },
    ],
    [
      "Did not finish",
      "failed",
      (): ApiResponse => {
        return successfulResponse(
          investigationPayload({
            status: AIRunStatus.Error,
            errorMessage: "The provider timed out.",
          }),
        );
      },
    ],
  ])(
    'names the state "%s" in the investigation step\'s neutral pill, marked %s',
    async (text: string, indicator: string, response: () => ApiResponse) => {
      postMock.mockResolvedValue(response() as never);

      renderPanel();
      await flush();

      const badge: HTMLElement = screen.getByTestId(
        "ai-card-step-investigation-pill",
      );
      expect(badge).toHaveTextContent(text);
      expect(badge).toHaveAttribute("data-indicator", indicator);
      // The pill itself never changes colour with the state.
      expect(badge).toHaveClass("bg-gray-50", "text-gray-700", "ring-gray-200");
      expect(badge.className).not.toMatch(
        /(^|\s)(bg|text|ring)-(green|indigo|red|amber|rose|emerald)-/,
      );
      /*
       * It sits on step 1's title line (block 43: each step has its own
       * pill), and the step's mark says the same at a glance.
       */
      const step: HTMLElement = screen.getByTestId(
        "ai-card-step-investigation",
      );
      expect(
        screen.getByTestId("ai-card-step-investigation-status"),
      ).toContainElement(badge);
      expect(step).toContainElement(badge);
      expect(step).toHaveAttribute("data-indicator", indicator);
      expect(step).toHaveAccessibleName("Investigation");
    },
  );

  test("reads summary, report, cluster access, working, then actions, in that order", async () => {
    postMock.mockResolvedValue(fullReportResponse() as never);

    renderPanel();
    await flush();

    const order: Array<HTMLElement> = [
      screen.getByRole("region", { name: "Investigation summary" }),
      screen.getByRole("region", { name: "Investigation report" }),
      screen.getByTestId("cluster-access-notice"),
      runDetails(),
      screen.getByTestId("investigation-actions"),
    ];

    for (let index: number = 1; index < order.length; index++) {
      expect(
        order[index - 1]!.compareDocumentPosition(order[index]!) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    }

    /*
     * The report comes first: nothing about clusters stands above the
     * answer. The open report starts with it, and fixing comes after all
     * of it, in step 2.
     */
    const open: HTMLElement = screen.getByTestId("investigation-report-open");
    expect(open.firstElementChild).toContainElement(
      screen.getByRole("region", { name: "Investigation summary" }),
    );
    expect(
      screen
        .getByTestId("investigation-actions")
        .compareDocumentPosition(screen.getByTestId("remediation-step")) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("separates the report from its working and its actions with hairlines, not boxes", async () => {
    postMock.mockResolvedValue(fullReportResponse() as never);

    renderPanel();
    await flush();

    expect(runDetails()).toHaveClass("border-t", "border-gray-200", "pt-5");
    expect(classTokens(runDetails())).not.toContain("border");
    expect(runDetails().className).not.toMatch(/rounded|shadow|bg-/);

    const actions: HTMLElement = screen.getByTestId("investigation-actions");
    expect(actions).toHaveClass("border-t", "border-gray-200", "pt-5");
    expect(classTokens(actions)).not.toContain("border");
    expect(actions.className).not.toMatch(/rounded|shadow|bg-/);
  });

  test("gives every heading inside the card the same weight and size", async () => {
    postMock.mockResolvedValue(fullReportResponse() as never);

    renderPanel();
    await flush();

    const region: HTMLElement = screen.getByRole("region", {
      name: "OneUptime AI",
    });
    const headings: Array<HTMLElement> = within(region).getAllByRole("heading");
    // The step's title, then the report's own (Remediation is step 2's).
    expect(
      headings.map((heading: HTMLElement): string => {
        return heading.textContent || "";
      }),
    ).toEqual([
      "Investigation",
      "Summary",
      "Most likely root cause",
      "Suggested next steps",
      "Evidence and activity",
      VERDICT_QUESTION,
    ]);

    for (const heading of headings) {
      expect(heading.tagName).toBe("H3");
      expect(heading).toHaveClass("text-sm", "font-semibold", "text-gray-900");
      expect(heading.className).not.toMatch(/uppercase|amber|indigo/);
    }
  });

  test("asks for the verdict in plain words", async () => {
    postMock.mockResolvedValue(completedResponse() as never);

    renderPanel();
    await flush();

    expect(VERDICT_QUESTION).toBe("Was this analysis correct?");
    expect(
      screen.getByRole("heading", { level: 3, name: VERDICT_QUESTION }),
    ).toBeVisible();
    const answers: HTMLElement = screen.getByRole("group", {
      name: VERDICT_QUESTION,
    });
    expect(
      within(answers)
        .getAllByRole("button")
        .map((button: HTMLElement): string => {
          return button.textContent || "";
        }),
    ).toEqual(["Confirmed", "Rejected"]);
  });

  /*
   * The card says what it holds the same way in every state - what OneUptime
   * AI found, and what it is doing about it - and each step's pill says how
   * that step stands: only a queued or running investigation is live.
   */
  test("describes the card the same way in every state; only the pill says a run is live", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({ status: AIRunStatus.Running }),
      ) as never,
    );
    const view: ReturnType<typeof render> = renderPanel();
    await flush();

    expect(screen.getByTestId("card-description")).toHaveTextContent(
      AI_CARD_DESCRIPTION,
    );
    expect(
      screen.getByTestId("ai-card-step-investigation-pill"),
    ).toHaveAttribute("data-indicator", "live");
    view.unmount();

    postMock.mockReset();
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Error,
          errorMessage: "The provider timed out.",
        }),
      ) as never,
    );
    renderPanel();
    await flush();

    // A run that stopped is not live any more.
    expect(screen.getByTestId("card-description")).toHaveTextContent(
      AI_CARD_DESCRIPTION,
    );
    expect(
      screen.getByTestId("ai-card-step-investigation-pill"),
    ).toHaveAttribute("data-indicator", "failed");
  });

  test("tells a live run's story without a frame or a progress bar of its own", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Running,
          events: [activityEvent],
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    const live: HTMLElement = screen.getByRole("region", {
      name: "Live investigation",
    });
    expect(live.className).toBe("space-y-4");
    expect(
      within(live).getByRole("heading", {
        level: 3,
        name: "OneUptime AI is investigating",
      }),
    ).toBeVisible();
    expect(live).toContainElement(screen.getByTestId("investigation-activity"));
    // The step's pulsing pill says the run is moving; no hairline bar.
    expect(
      screen
        .getByRole("region", { name: "OneUptime AI" })
        .querySelector(".h-0\\.5"),
    ).toBeNull();
  });

  test("states a failure as a line with a red mark, not a red box", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Error,
          errorMessage: "The model provider timed out.",
          events: [activityEvent],
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    const failure: HTMLElement = screen.getByTestId("investigation-error");
    expect(failure).toHaveTextContent(
      "The investigation stopped before it could report.",
    );
    expect(failure).toHaveTextContent("The model provider timed out.");
    expect(failure.className).toBe("flex items-start gap-3");
    expect(failure.querySelector("svg")?.getAttribute("class")).toContain(
      "text-red-600",
    );
    for (const paragraph of Array.from(failure.querySelectorAll("p"))) {
      expect(paragraph.className).not.toMatch(/red/);
    }
  });

  test.each([
    [
      "Preparing the final report",
      (): ApiResponse => {
        return completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: true,
        });
      },
    ],
    [
      "No investigation report was published.",
      (): ApiResponse => {
        return completedResponse({
          analysisMarkdown: null,
          isAnalysisPending: false,
        });
      },
    ],
  ])(
    'stands "%s" in for the report as a plain line',
    async (title: string, response: () => ApiResponse) => {
      postMock.mockResolvedValue(response() as never);

      renderPanel();
      await flush();

      const line: HTMLElement = screen
        .getByText(title)
        .closest("div")!.parentElement!;
      expect(line.className).toBe("flex items-start gap-3");
      expect(screen.getByText(title)).toHaveClass(
        "text-sm",
        "font-medium",
        "text-gray-900",
      );
      expect(panelsInsideTheCard()).toEqual([]);
    },
  );

  test("renders no block inside a paragraph in any state", async () => {
    const consoleError: ReturnType<typeof jest.spyOn> = jest.spyOn(
      console,
      "error",
    );

    try {
      for (const [, response] of STATES) {
        postMock.mockReset();
        postMock.mockResolvedValue(response() as never);
        const view: ReturnType<typeof render> = renderPanel();
        await flush();

        expect(view.container.querySelectorAll("p div")).toHaveLength(0);
        view.unmount();
      }

      expect(
        consoleError.mock.calls.some((args: Array<unknown>): boolean => {
          return args.some((value: unknown): boolean => {
            return (
              typeof value === "string" && value.includes("validateDOMNesting")
            );
          });
        }),
      ).toBe(false);
    } finally {
      consoleError.mockRestore();
    }
  });
});

/*
 * The conversation with OneUptime AI is supplied by the page and placed by
 * the panel, which closes the AI card with it in every state.
 * With no run the page used to show two cards: the explanation of why
 * nothing was investigated, and the conversation in a card of its own under
 * it. There is one AI card now, whatever OneUptime AI did.
 */
describe("InvestigationPanel conversation slot", () => {
  const renderConversationMock: MockFunction = getJestMockFunction();

  function renderWithConversation(): ReturnType<typeof render> {
    renderConversationMock.mockImplementation(((
      slot: InvestigationConversationSlot,
    ): React.ReactElement => {
      return React.createElement(
        "div",
        {
          "data-testid": "conversation",
          "data-stage": slot.investigationStage,
        },
        "Ask OneUptime AI",
      );
    }) as never);

    return render(
      <InvestigationPanel
        subjectType="incident"
        subjectId={INCIDENT_ID}
        renderConversation={(slot: InvestigationConversationSlot) => {
          return renderConversationMock(slot) as React.ReactElement;
        }}
      />,
    );
  }

  function noReportResponse(): ApiResponse {
    return successfulResponse(
      investigationPayload({ status: AIRunStatus.Completed }),
    );
  }

  interface SlotState {
    name: string;
    arrange: () => void;
    badge: string;
    stage: string;
  }

  const STATES: Array<SlotState> = [
    {
      name: "the status is still loading",
      arrange: (): void => {
        postMock.mockReturnValue(new Promise<never>(() => {}) as never);
      },
      badge: "Checking",
      stage: "checking",
    },
    {
      name: "no investigation ran",
      arrange: (): void => {
        postMock.mockResolvedValue(noInvestigationResponse() as never);
      },
      badge: "Not investigated",
      stage: "none",
    },
    {
      name: "the status could not be loaded",
      arrange: (): void => {
        postMock.mockRejectedValue(new Error("Offline") as never);
      },
      badge: "Unable to check",
      stage: "none",
    },
    {
      name: "an investigation is queued",
      arrange: (): void => {
        postMock.mockResolvedValue(
          successfulResponse(
            investigationPayload({ status: AIRunStatus.Queued }),
          ) as never,
        );
      },
      badge: "Queued",
      stage: "underway",
    },
    {
      name: "an investigation is running",
      arrange: (): void => {
        postMock.mockResolvedValue(
          successfulResponse(
            investigationPayload({
              status: AIRunStatus.Running,
              events: [activityEvent],
            }),
          ) as never,
        );
      },
      badge: "Investigating…",
      stage: "underway",
    },
    {
      name: "the report is being written",
      arrange: (): void => {
        postMock.mockResolvedValue(
          successfulResponse(
            investigationPayload({
              status: AIRunStatus.Completed,
              isAnalysisPending: true,
            }),
          ) as never,
        );
      },
      badge: "Preparing report…",
      stage: "underway",
    },
    {
      name: "a report is on screen",
      arrange: (): void => {
        postMock.mockResolvedValue(completedResponse() as never);
      },
      badge: "Completed",
      stage: "reported",
    },
    {
      name: "the run finished without a report",
      arrange: (): void => {
        postMock.mockResolvedValue(noReportResponse() as never);
      },
      badge: "No report",
      stage: "none",
    },
    {
      name: "the run stopped before it could report",
      arrange: (): void => {
        postMock.mockResolvedValue(
          successfulResponse(
            investigationPayload({
              status: AIRunStatus.Error,
              errorMessage: "The provider timed out.",
              events: [activityEvent],
            }),
          ) as never,
        );
      },
      badge: "Did not finish",
      stage: "none",
    },
  ];

  afterEach(() => {
    renderConversationMock.mockReset();
  });

  test.each(
    STATES.map((state: SlotState): [string, SlotState] => {
      return [state.name, state];
    }),
  )(
    "is one card that the conversation closes when %s",
    async (_name: string, state: SlotState) => {
      state.arrange();

      renderWithConversation();
      await flush();

      expect(
        screen.getByTestId("ai-card-step-investigation-pill"),
      ).toHaveTextContent(state.badge);

      // One card, one titled header, one region: never a second card.
      const cards: Array<HTMLElement> = screen.getAllByTestId("card");
      expect(cards).toHaveLength(1);
      expect(
        screen.getAllByRole("heading", { level: 2, name: "OneUptime AI" }),
      ).toHaveLength(1);

      const region: HTMLElement = screen.getByRole("region", {
        name: "OneUptime AI",
      });
      const conversation: HTMLElement = screen.getByTestId("conversation");

      expect(cards[0]).toContainElement(region);
      expect(region).toContainElement(conversation);
      // It is the last thing in the card, after whatever the state shows.
      expect(region.lastElementChild).toBe(conversation);
      expect(region.children.length).toBeGreaterThan(1);
      expect(screen.getAllByTestId("conversation")).toHaveLength(1);
    },
  );

  test.each(
    STATES.map((state: SlotState): [string, string, SlotState] => {
      return [state.stage, state.name, state];
    }),
  )(
    "tells the conversation the investigation is %s when %s",
    async (stage: string, _name: string, state: SlotState) => {
      state.arrange();

      renderWithConversation();
      await flush();

      expect(screen.getByTestId("conversation")).toHaveAttribute(
        "data-stage",
        stage,
      );
    },
  );

  test("shows the conversation at once, before the investigation status arrives", async () => {
    const deferred: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock.mockReturnValue(deferred.promise as never);

    renderWithConversation();
    await flush();

    expect(screen.getByText("Checking investigation status…")).toBeVisible();
    expect(screen.getByTestId("conversation")).toHaveAttribute(
      "data-stage",
      "checking",
    );

    await resolveDeferred(deferred, completedResponse());

    expect(screen.getByTestId("conversation")).toHaveAttribute(
      "data-stage",
      "reported",
    );
    expect(screen.getAllByTestId("card")).toHaveLength(1);
  });

  /*
   * The conversation used to be handed a different place for a subject with
   * a run and one without, so React threw it away and built it again the
   * moment an investigation appeared: whatever a responder was typing went
   * with it. It now keeps one slot in the card for every state.
   */
  describe("stays mounted while the card around it changes", () => {
    let mountCount: number = 0;
    let unmountCount: number = 0;

    const TypingConversation: React.FunctionComponent<{
      stage: string;
    }> = (props: { stage: string }): React.ReactElement => {
      const [draft, setDraft] = React.useState<string>("");

      React.useEffect(() => {
        mountCount += 1;

        return () => {
          unmountCount += 1;
        };
      }, []);

      return (
        <div data-testid="conversation" data-stage={props.stage}>
          <textarea
            aria-label="Ask OneUptime AI"
            value={draft}
            onChange={(event: React.ChangeEvent<HTMLTextAreaElement>) => {
              setDraft(event.target.value);
            }}
          />
        </div>
      );
    };

    function renderWithTypingConversation(
      subjectId: ObjectID = INCIDENT_ID,
    ): React.ReactElement {
      return (
        <InvestigationPanel
          subjectType="incident"
          subjectId={subjectId}
          renderConversation={(slot: InvestigationConversationSlot) => {
            return <TypingConversation stage={slot.investigationStage} />;
          }}
        />
      );
    }

    function draft(): HTMLTextAreaElement {
      return screen.getByRole("textbox", {
        name: "Ask OneUptime AI",
      }) as HTMLTextAreaElement;
    }

    beforeEach(() => {
      mountCount = 0;
      unmountCount = 0;
    });

    test("a question being typed survives an investigation starting and reporting", async () => {
      postMock
        .mockResolvedValueOnce(noInvestigationResponse() as never)
        .mockResolvedValueOnce(
          successfulResponse(
            investigationPayload({ status: AIRunStatus.Queued }),
          ) as never,
        )
        .mockResolvedValueOnce(
          successfulResponse(
            investigationPayload({
              status: AIRunStatus.Running,
              events: [activityEvent],
            }),
          ) as never,
        )
        .mockResolvedValue(completedResponse() as never);

      render(renderWithTypingConversation());
      await flush();

      expect(screen.getByText("Not investigated")).toBeVisible();
      fireEvent.change(draft(), {
        target: { value: "Which deploy changed the pool size?" },
      });
      const element: HTMLTextAreaElement = draft();

      const seen: Array<string> = [];

      for (const badge of ["Queued", "Investigating…", "Completed"]) {
        await advanceFastPolls();
        expect(
          screen.getByTestId("ai-card-step-investigation-pill"),
        ).toHaveTextContent(badge);
        // The very same element, with what was typed still in it.
        expect(draft()).toBe(element);
        expect(draft().value).toBe("Which deploy changed the pool size?");
        seen.push(
          screen.getByTestId("conversation").getAttribute("data-stage") || "",
        );
      }

      expect(seen).toEqual(["underway", "underway", "reported"]);
      expect(mountCount).toBe(1);
      expect(unmountCount).toBe(0);
    });

    test("it survives the status loading, a failed run and a retry of the status", async () => {
      const deferred: Deferred<ApiResponse> = createDeferred<ApiResponse>();
      postMock.mockReturnValueOnce(deferred.promise as never).mockResolvedValue(
        successfulResponse(
          investigationPayload({
            status: AIRunStatus.Error,
            errorMessage: "The provider timed out.",
          }),
        ) as never,
      );

      render(renderWithTypingConversation());
      await flush();

      // Typed while the card is still asking whether a run exists.
      fireEvent.change(draft(), { target: { value: "Is this the pool?" } });
      const element: HTMLTextAreaElement = draft();

      await resolveDeferred(deferred, noInvestigationResponse());
      expect(screen.getByText("Not investigated")).toBeVisible();
      expect(draft()).toBe(element);

      await advanceFastPolls();
      expect(screen.getByText("Did not finish")).toBeVisible();
      expect(draft()).toBe(element);
      expect(draft().value).toBe("Is this the pool?");
      expect(mountCount).toBe(1);
      expect(unmountCount).toBe(0);
    });

    test("the page still decides what a new incident starts with", async () => {
      postMock.mockResolvedValue(completedResponse() as never);

      const view: ReturnType<typeof render> = render(
        renderWithTypingConversation(),
      );
      await flush();
      expect(screen.getByTestId("conversation")).toHaveAttribute(
        "data-stage",
        "reported",
      );

      // The next incident's status is not known yet: no stale "reported".
      postMock.mockReset();
      postMock.mockReturnValue(new Promise<never>(() => {}) as never);
      view.rerender(renderWithTypingConversation(ALERT_ID));
      await flush();

      expect(screen.getByTestId("conversation")).toHaveAttribute(
        "data-stage",
        "checking",
      );
      expect(screen.getAllByTestId("card")).toHaveLength(1);
    });
  });

  test("renders nothing extra when the page supplies no conversation", async () => {
    postMock.mockResolvedValue(noInvestigationResponse() as never);

    renderPanel();
    await flush();

    expect(screen.queryByTestId("conversation")).toBeNull();
    expect(screen.getAllByTestId("card")).toHaveLength(1);
    // The two steps close the card: the investigation, then remediation.
    const steps: HTMLElement = screen.getByTestId("ai-card-steps");
    expect(
      screen.getByRole("region", { name: "OneUptime AI" }).lastElementChild,
    ).toBe(steps);
    expect(screen.getByTestId("ai-card-step-investigation")).toContainElement(
      screen.getByTestId("investigation-not-started"),
    );
    expect(steps.lastElementChild).toBe(screen.getByTestId("remediation-step"));
  });
});

/*
 * What came of pressing a button in the card (a verdict) is said the way
 * the card says everything else: a mark, a sentence and a quieter line.
 * They were green and red alert boxes, the loudest things in a card that
 * draws no boxes. A fix pull request's are the Remediation step's
 * (RemediationCodeFix's suite).
 */
describe("InvestigationPanel says what happened in a notice, not a box", () => {
  const BOX_CLASS: RegExp =
    /(^|\s)(bg-(red|green|emerald|rose|amber|blue)-(50|100)|border-(red|green|emerald|rose|amber|blue)-\d{3}|rounded-xl|rounded-2xl|shadow(-sm|-md|-lg)?)(\s|$)/;

  function boxesInside(element: HTMLElement): Array<string> {
    return [element, ...Array.from(element.querySelectorAll("*"))]
      .filter((node: Element): boolean => {
        return BOX_CLASS.test(node.getAttribute("class") || "");
      })
      .map((node: Element): string => {
        return `<${node.tagName.toLowerCase()} class="${node.getAttribute("class")}">`;
      });
  }

  test("a verdict that could not be saved is a line with a red mark", async () => {
    postMock
      .mockResolvedValueOnce(completedResponse() as never)
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          500,
          { message: "Verdict storage is unavailable." },
          {},
        ) as never,
      );

    renderPanel();
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "Rejected" }));
    await flush();

    const notice: HTMLElement = screen.getByTestId(
      "investigation-verdict-error",
    );
    expect(notice).toHaveAttribute("role", "alert");
    expect(notice).toHaveTextContent(
      "Could not save your verdictVerdict storage is unavailable.",
    );
    expect(boxesInside(notice)).toEqual([]);
    expect(notice.querySelector(".text-red-600")).not.toBeNull();
  });

  test("the run's own failure uses the same notice", async () => {
    postMock.mockResolvedValue(
      successfulResponse(
        investigationPayload({
          status: AIRunStatus.Error,
          errorMessage: "The provider timed out.",
        }),
      ) as never,
    );

    renderPanel();
    await flush();

    const failure: HTMLElement = screen.getByTestId("investigation-error");
    expect(failure).toHaveTextContent(
      "The investigation stopped before it could report.The LLM provider did not answer in time.",
    );
    // The provider's own words are a quoted line under Details, not a box.
    expect(screen.getByTestId("investigation-error-details")).toHaveTextContent(
      "The provider timed out.",
    );
    expect(boxesInside(failure)).toEqual([]);

    // One notice component: the same skeleton as the messages above.
    expect(failure.className).toBe("flex items-start gap-3");
  });

  test("none of the card's messages nests a block inside a paragraph", async () => {
    const consoleError: ReturnType<typeof jest.spyOn> = jest
      .spyOn(console, "error")
      .mockImplementation(() => {});

    try {
      postMock
        .mockResolvedValueOnce(completedResponse() as never)
        .mockResolvedValueOnce(
          new HTTPErrorResponse(500, { message: "No storage." }, {}) as never,
        );

      renderPanel();
      await flush();
      fireEvent.click(screen.getByRole("button", { name: "Confirmed" }));
      await flush();

      expect(screen.getAllByRole("alert")).toHaveLength(1);
      expect(
        screen
          .getByRole("region", { name: "OneUptime AI" })
          .querySelectorAll("p div"),
      ).toHaveLength(0);
      expect(
        consoleError.mock.calls.some((args: Array<unknown>): boolean => {
          return args.some((value: unknown): boolean => {
            return (
              typeof value === "string" && value.includes("validateDOMNesting")
            );
          });
        }),
      ).toBe(false);
    } finally {
      consoleError.mockRestore();
    }
  });
});

/*
 * BLOCK 43: "Investigation would basically fold into one step. Remediation
 * would show as well." A finished investigation shows its answer - the
 * TL;DR, or the report's own Summary - with "Show full report"; the report,
 * its working and the verdict are one press away, and "View full report"
 * in the page's header opens them. A new run, or another record, starts
 * folded again. The reader of this suite does not open it on their own.
 */
describe("InvestigationPanel folds a finished investigation", () => {
  beforeEach(() => {
    isReaderOpeningTheReport = false;
  });

  function toggle(): HTMLElement {
    return screen.getByTestId("investigation-report-toggle");
  }

  test("to its TL;DR and Show full report: the report, its working and the verdict wait under it", async () => {
    postMock.mockResolvedValue(
      completedResponse({ analysisTldr: TLDR }) as never,
    );

    renderPanel();
    await flush();

    const folded: HTMLElement = screen.getByTestId(
      "investigation-report-folded",
    );
    const summary: HTMLElement = screen.getByTestId(
      "investigation-report-summary",
    );
    expect(folded).toContainElement(summary);
    expect(summary.tagName).toBe("P");
    expect(summary).toHaveTextContent(TLDR);
    expect(summary).toHaveClass("text-base", "font-semibold");
    // In its own reading direction, as the report's TL;DR is.
    expect(summary).toHaveAttribute("dir", "auto");

    expect(toggle()).toHaveTextContent("Show full report");
    expect(toggle()).toHaveAttribute("aria-expanded", "false");
    expect(toggle()).toHaveAttribute("aria-controls", folded.id);
    expect(folded.id).not.toBe("");

    // None of the rest is drawn: the report, its working, the rating.
    expect(screen.queryByLabelText("Investigation report")).toBeNull();
    expect(screen.queryByTestId("investigation-details")).toBeNull();
    expect(screen.queryByText(VERDICT_QUESTION)).toBeNull();
    expect(markdownViewerMock).not.toHaveBeenCalled();

    // The step says it is done, and step 2 follows it.
    expect(
      screen.getByTestId("ai-card-step-investigation-pill"),
    ).toHaveTextContent("Completed");
    expect(
      screen
        .getByTestId("ai-card-step-investigation")
        .compareDocumentPosition(screen.getByTestId("remediation-step")) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("to the report's own Summary when it has no TL;DR, as plain text", async () => {
    postMock.mockResolvedValue(structuredResponse() as never);

    renderPanel();
    await flush();

    const summary: HTMLElement = screen.getByTestId(
      "investigation-report-summary",
    );
    expect(summary).toHaveTextContent(REPORT_SUMMARY);
    expect(summary).toHaveClass("text-sm", "text-gray-700");
    expect(summary).not.toHaveClass("font-semibold");
    expect(summary).toHaveAttribute("dir", "auto");
    // Never as markdown: no chip, no link, nothing the report's viewer drew.
    expect(summary.querySelector("button, a")).toBeNull();
    expect(markdownViewerMock).not.toHaveBeenCalled();
  });

  test("a report with nothing to fold to is shown whole, with no toggle", async () => {
    postMock.mockResolvedValue(completedResponse() as never);

    renderPanel();
    await flush();

    expect(screen.getByTestId("investigation-report-open")).toBeVisible();
    expect(screen.getByLabelText("Investigation report")).toBeInTheDocument();
    expect(screen.queryByTestId("investigation-report-toggle")).toBeNull();
    expect(screen.getByText(VERDICT_QUESTION)).toBeVisible();
  });

  test("Show full report opens the report, its working and the verdict; Show less folds it back", async () => {
    postMock.mockResolvedValue(
      completedResponse({ analysisTldr: TLDR }) as never,
    );

    renderPanel();
    await flush();

    fireEvent.click(toggle());

    const open: HTMLElement = screen.getByTestId("investigation-report-open");
    expect(open).toContainElement(
      screen.getByLabelText("Investigation report"),
    );
    expect(open).toContainElement(screen.getByTestId("investigation-details"));
    expect(open).toContainElement(screen.getByTestId("investigation-actions"));
    expect(screen.queryByTestId("investigation-report-summary")).toBeNull();
    // The report's own summary leads it, as before.
    expect(screen.getByLabelText("Investigation summary")).toHaveTextContent(
      TLDR,
    );

    // The toggle closes the report it opened, at its end.
    expect(toggle()).toHaveTextContent("Show less");
    expect(toggle()).toHaveAttribute("aria-expanded", "true");
    expect(open.lastElementChild).toBe(toggle());

    fireEvent.click(toggle());

    expect(screen.getByTestId("investigation-report-folded")).toBeVisible();
    expect(screen.queryByLabelText("Investigation report")).toBeNull();
    expect(toggle()).toHaveAttribute("aria-expanded", "false");
  });

  test("stays open across polls of the same run", async () => {
    postMock.mockResolvedValue(
      completedResponse({ analysisTldr: TLDR }) as never,
    );

    renderPanel();
    await flush();
    fireEvent.click(toggle());

    await tick(SETTLED_POLL_INTERVAL_MS);
    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(postMock).toHaveBeenCalledTimes(3);
    expect(screen.getByTestId("investigation-report-open")).toBeVisible();
  });

  test("a new run on the same record, or another record, starts folded again", async () => {
    const nextSubject: Deferred<ApiResponse> = createDeferred<ApiResponse>();
    postMock
      .mockResolvedValueOnce(completedResponse({ analysisTldr: TLDR }) as never)
      .mockResolvedValueOnce(
        completedResponse({
          runId: NEXT_RUN_ID,
          analysisTldr: "A second, different cause.",
        }) as never,
      )
      .mockReturnValueOnce(nextSubject.promise as never);

    const view: ReturnType<typeof render> = renderPanel();
    await flush();
    fireEvent.click(toggle());
    expect(screen.getByTestId("investigation-report-open")).toBeVisible();

    await tick(SETTLED_POLL_INTERVAL_MS);

    expect(
      screen.getByTestId("investigation-report-summary"),
    ).toHaveTextContent("A second, different cause.");
    expect(toggle()).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(toggle());
    view.rerender(
      <InvestigationPanel subjectType="alert" subjectId={ALERT_ID} />,
    );
    await flush();
    await resolveDeferred(
      nextSubject,
      completedResponse({
        runId: NEXT_RUN_ID,
        analysisTldr: "The alert cleared on its own.",
      }),
    );

    expect(
      screen.getByTestId("investigation-report-summary"),
    ).toHaveTextContent("The alert cleared on its own.");
    expect(toggle()).toHaveAttribute("aria-expanded", "false");
  });

  /*
   * "View full report" in the event's header jumps to the card
   * (scrollToAIInvestigationPanel), which announces it: a report the
   * header points at is never left folded under the reader.
   */
  test("the header's View full report opens it", async () => {
    postMock.mockResolvedValue(
      completedResponse({ analysisTldr: TLDR }) as never,
    );

    renderPanel();
    await flush();
    expect(toggle()).toHaveAttribute("aria-expanded", "false");

    act(() => {
      window.dispatchEvent(new Event(AI_INVESTIGATION_OPEN_REPORT_EVENT));
    });

    expect(screen.getByTestId("investigation-report-open")).toBeVisible();
    expect(screen.getByLabelText("Investigation report")).toBeInTheDocument();
  });

  test("stops listening for it once the card is gone", async () => {
    const removeSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      window,
      "removeEventListener",
    );
    postMock.mockResolvedValue(noInvestigationResponse() as never);

    const view: ReturnType<typeof render> = renderPanel();
    await flush();
    view.unmount();

    expect(
      removeSpy.mock.calls.some((call: Array<unknown>): boolean => {
        return call[0] === AI_INVESTIGATION_OPEN_REPORT_EVENT;
      }),
    ).toBe(true);
    removeSpy.mockRestore();
  });

  /*
   * The two steps share a rail: step 1's line runs down to step 2's mark
   * while both are drawn, and the mark says how the step went - a check
   * once it is done, its number otherwise.
   */
  test("draws the investigation as step 1 of 2, its mark a check once it reports", async () => {
    postMock
      .mockResolvedValueOnce(
        successfulResponse(
          investigationPayload({ status: AIRunStatus.Running }),
        ) as never,
      )
      .mockResolvedValue(completedResponse({ analysisTldr: TLDR }) as never);

    renderPanel();
    await flush();

    const step: HTMLElement = screen.getByTestId("ai-card-step-investigation");
    expect(step).toHaveAttribute("data-step", "1");
    expect(step).toHaveAttribute("data-indicator", "live");
    expect(
      screen.getByTestId("ai-card-step-investigation-mark"),
    ).toHaveTextContent("1");
    expect(
      screen.getByTestId("ai-card-step-investigation-rail"),
    ).toBeInTheDocument();
    expect(step).toHaveAccessibleName("Investigation");
    // While it runs, the Remediation step is told it waits.
    expect(lastRemediationStepProps().investigationStage).toBe("underway");

    await advanceFastPolls();

    expect(step).toHaveAttribute("data-indicator", "done");
    expect(
      screen.getByTestId("ai-card-step-investigation-mark"),
    ).not.toHaveTextContent("1");
    expect(
      screen
        .getByTestId("ai-card-step-investigation-mark")
        .querySelector("svg"),
    ).not.toBeNull();
    expect(lastRemediationStepProps().investigationStage).toBe("reported");
  });
});

/*
 * TRY AGAIN, AND A RUN THAT WAITS TO (issues #6437, #6438).
 *
 * An investigation that did not finish offered nothing to press. Now the
 * server says whether this reader may start it again (mayTryAgain: who may
 * change the incident or alert), the card offers Try again to them, and
 * pressing it starts a new run the card then follows. A run whose attempt
 * failed and that waits to try again by itself says so and when, and the
 * activity is told the run's status and times, so no step spins after the
 * run stopped and each step says when it happened.
 */
describe("InvestigationPanel Try again", () => {
  const TRY_AGAIN_PATH: string = "/ai-investigation/try-again";
  const RETRY_AT: string = "2026-08-07T12:05:00.000Z";

  function failedRunPayload(
    status: AIRunStatus = AIRunStatus.Error,
    mayTryAgain: boolean = true,
  ): JSONObject {
    const payload: JSONObject = investigationPayload({
      status,
      errorMessage: "The model provider timed out.",
      events: [activityEvent],
    });

    payload["mayTryAgain"] = mayTryAgain;

    return payload;
  }

  function queuedPayload(retryAt?: string): JSONObject {
    const payload: JSONObject = investigationPayload({
      status: AIRunStatus.Queued,
      runId: NEXT_RUN_ID,
      events: [activityEvent],
    });

    if (retryAt) {
      (payload["run"] as JSONObject)["retryAt"] = retryAt;
    }

    return payload;
  }

  function tryAgainPosts(): Array<PostRequest> {
    return (postMock.mock.calls as Array<Array<PostRequest>>)
      .map((call: Array<PostRequest>): PostRequest => {
        return call[0]!;
      })
      .filter((request: PostRequest): boolean => {
        return request.url.toString().endsWith(TRY_AGAIN_PATH);
      });
  }

  function tryAgainButton(): HTMLElement | null {
    return screen.queryByRole("button", { name: "Try again" });
  }

  test.each([AIRunStatus.Error, AIRunStatus.Stale, AIRunStatus.Cancelled])(
    "a %s run offers Try again to who may start it, and pressing it starts a new run the card follows",
    async (status: AIRunStatus) => {
      let hasTriedAgain: boolean = false;
      postMock.mockImplementation((request: unknown): unknown => {
        const url: string = (request as PostRequest).url.toString();

        if (url.endsWith(TRY_AGAIN_PATH)) {
          hasTriedAgain = true;
          return Promise.resolve(successfulResponse({ aiRunId: NEXT_RUN_ID }));
        }

        return Promise.resolve(
          successfulResponse(
            hasTriedAgain ? queuedPayload() : failedRunPayload(status),
          ),
        );
      });

      renderPanel();
      await flush();

      expect(screen.getByTestId("investigation-error")).toBeVisible();
      const button: HTMLElement = tryAgainButton()!;
      expect(button).toHaveAttribute(
        "data-testid",
        "investigation-error-try-again",
      );

      await act(async () => {
        fireEvent.click(button);
      });
      await flush();

      expect(tryAgainPosts()).toHaveLength(1);
      expect(tryAgainPosts()[0]!.data).toEqual({
        subjectType: "incident",
        subjectId: INCIDENT_ID.toString(),
      });
      // The card read where the run stands at once: the new run is queued.
      expect(screen.queryByTestId("investigation-error")).toBeNull();
      expect(
        screen.getByTestId("ai-card-step-investigation-pill"),
      ).toHaveTextContent("Queued");
    },
  );

  test("an alert's Try again starts the alert's investigation", async () => {
    postMock.mockImplementation((request: unknown): unknown => {
      const url: string = (request as PostRequest).url.toString();

      return Promise.resolve(
        successfulResponse(
          url.endsWith(TRY_AGAIN_PATH)
            ? { aiRunId: NEXT_RUN_ID }
            : failedRunPayload(),
        ),
      );
    });

    renderPanel({ subjectType: "alert", subjectId: ALERT_ID });
    await flush();

    await act(async () => {
      fireEvent.click(tryAgainButton()!);
    });
    await flush();

    expect(tryAgainPosts()[0]!.data).toEqual({
      subjectType: "alert",
      subjectId: ALERT_ID.toString(),
    });
  });

  test("who may not start it again gets the notice, and no Try again", async () => {
    postMock.mockResolvedValue(
      successfulResponse(failedRunPayload(AIRunStatus.Error, false)) as never,
    );

    renderPanel();
    await flush();

    expect(screen.getByTestId("investigation-error")).toBeVisible();
    expect(tryAgainButton()).toBeNull();
  });

  test("an older server that does not say gets no Try again", async () => {
    const payload: JSONObject = failedRunPayload();
    delete payload["mayTryAgain"];
    postMock.mockResolvedValue(successfulResponse(payload) as never);

    renderPanel();
    await flush();

    expect(screen.getByTestId("investigation-error")).toBeVisible();
    expect(tryAgainButton()).toBeNull();
  });

  test("a refusal is said under the button, in the server's words", async () => {
    postMock.mockImplementation((request: unknown): unknown => {
      const url: string = (request as PostRequest).url.toString();

      if (url.endsWith(TRY_AGAIN_PATH)) {
        return Promise.resolve(
          new HTTPErrorResponse(
            400,
            {
              message:
                "This incident's investigation is queued or running already.",
            },
            {},
          ),
        );
      }

      return Promise.resolve(successfulResponse(failedRunPayload()));
    });

    renderPanel();
    await flush();

    await act(async () => {
      fireEvent.click(tryAgainButton()!);
    });
    await flush();

    expect(
      screen.getByTestId("investigation-error-try-again-error"),
    ).toHaveTextContent(
      "This incident's investigation is queued or running already.",
    );
    expect(tryAgainButton()).not.toBeDisabled();
  });

  test("a run waiting to try again by itself says so, and when", async () => {
    postMock.mockResolvedValue(
      successfulResponse(queuedPayload(RETRY_AT)) as never,
    );
    jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(false);

    renderPanel();
    await flush();

    expect(
      screen.getByTestId("ai-card-step-investigation-pill"),
    ).toHaveTextContent("Trying again soon");
    /*
     * Nothing moves until its time: the pill shows the calm clock of a
     * wait, not the pulse of a run at work.
     */
    expect(
      screen.getByTestId("ai-card-step-investigation-pill"),
    ).toHaveAttribute("data-indicator", "waiting");
    expect(
      document.querySelector('[class~="motion-safe:animate-ping"]'),
    ).toBeNull();
    expect(screen.getByLabelText("Live investigation")).toHaveTextContent(
      `The last attempt did not finish. OneUptime tries again at ${OneUptimeDate.getLocalTimeString(
        new Date(RETRY_AT),
        { use12HourFormat: false },
      )}; its steps so far are below.`,
    );
    // Nothing is investigating between attempts: the heading says what is next.
    expect(
      within(screen.getByLabelText("Live investigation")).getByRole("heading", {
        level: 3,
      }),
    ).toHaveTextContent("OneUptime AI will try again");
    expect(screen.getByLabelText("Live investigation")).not.toHaveTextContent(
      "OneUptime AI is investigating",
    );
    // It is not a failure: no notice, and nothing to press.
    expect(screen.queryByTestId("investigation-error")).toBeNull();
    expect(tryAgainButton()).toBeNull();
  });

  test("once its time has passed it is a queued run, waiting for a worker", async () => {
    postMock.mockResolvedValue(
      successfulResponse(queuedPayload("2026-08-07T11:59:00.000Z")) as never,
    );

    renderPanel();
    await flush();

    expect(
      screen.getByTestId("ai-card-step-investigation-pill"),
    ).toHaveTextContent("Queued");
    expect(screen.getByLabelText("Live investigation")).toHaveTextContent(
      "Waiting for a worker to pick this up",
    );
  });

  test("the activity is told the run's status and times, and shows each step's time", async () => {
    const payload: JSONObject = investigationPayload({
      status: AIRunStatus.Running,
      events: [activityEvent],
    });
    (payload["run"] as JSONObject)["startedAt"] = "2026-08-07T11:58:00.000Z";
    postMock.mockResolvedValue(successfulResponse(payload) as never);

    renderPanel();
    await flush();

    const props: ActivityFeedProps = lastActivityProps();
    expect(props.showStepTimes).toBe(true);
    expect(props.run?.status).toBe(AIRunStatus.Running);
    expect(new Date(props.run!.startedAt!).toISOString()).toBe(
      "2026-08-07T11:58:00.000Z",
    );
  });

  test("a failed run's activity is told it is over, so nothing in it spins", async () => {
    postMock.mockResolvedValue(successfulResponse(failedRunPayload()) as never);

    renderPanel();
    await flush();

    expect(lastActivityProps().run?.status).toBe(AIRunStatus.Error);
  });

  test("a report's activity is told the run's times, so it says when the run started and how long it took", async () => {
    const payload: JSONObject = investigationPayload({
      status: AIRunStatus.Completed,
      analysisMarkdown: ANALYSIS,
      events: [activityEvent],
      completedAt: COMPLETED_AT,
    });
    (payload["run"] as JSONObject)["createdAt"] = "2026-08-07T11:54:00.000Z";
    (payload["run"] as JSONObject)["startedAt"] = "2026-08-07T11:55:00.000Z";
    postMock.mockResolvedValue(successfulResponse(payload) as never);

    renderPanel();
    await flush();

    // The report's activity sits in its run details.
    expect(detailsToggle()).toHaveTextContent("Investigation activity");
    const run: ActivityFeedRun | undefined = lastActivityProps().run;
    expect(run?.status).toBe(AIRunStatus.Completed);
    expect(new Date(run!.createdAt!).toISOString()).toBe(
      "2026-08-07T11:54:00.000Z",
    );
    expect(new Date(run!.startedAt!).toISOString()).toBe(
      "2026-08-07T11:55:00.000Z",
    );
    expect(new Date(run!.completedAt!).toISOString()).toBe(COMPLETED_AT);
    // Finished: no wait for another attempt is carried into the report.
    expect(run?.retryAt).toBeUndefined();
  });
});

/*
 * #12430: the card read its investigation every 2.5 seconds while a run was
 * going and every 30 seconds after, for as long as its page was open - in
 * a hidden tab, on a resolved incident - and every look brought the run's
 * latest 500 events again, and a finished run's report with them. Now it
 * looks only while it can be seen, takes no settled looks on a resolved
 * record, and says what it holds, so it is sent only what changed.
 */
describe("InvestigationPanel reads only while it is seen, and only what changed", () => {
  function eventAt(sequence: number): JSONObject {
    return {
      _id: `00000000-0000-4000-8000-${String(sequence).padStart(12, "0")}`,
      sequence,
      eventType: AIRunEventType.ToolCallStarted,
      toolName: "search_logs",
      createdAt: new Date("2026-08-07T10:00:00.000Z"),
    };
  }

  function runningResponse(events: Array<JSONObject>): ApiResponse {
    return successfulResponse(
      investigationPayload({ status: AIRunStatus.Running, events }),
    );
  }

  // What a server sends of a run the card holds: the events after its newest.
  function eventsSinceResponse(data: {
    after: number;
    events: Array<JSONObject>;
    runId?: string | undefined;
  }): ApiResponse {
    const payload: JSONObject = investigationPayload({
      status: AIRunStatus.Running,
      events: data.events,
      runId: data.runId,
    });
    payload["eventsAfterSequence"] = data.after;
    return successfulResponse(payload);
  }

  function sequencesShown(): Array<number | undefined> {
    return lastActivityProps().events.map(
      (event: AIRunEvent): number | undefined => {
        return event.sequence;
      },
    );
  }

  function hasEarlierEventsShown(): boolean | undefined {
    return (lastActivityProps() as unknown as { hasEarlierEvents?: boolean })
      .hasEarlierEvents;
  }

  function heldSentAt(index: number): unknown {
    return postRequestAt(index).data["held"];
  }

  async function setTabVisibility(state: "visible" | "hidden"): Promise<void> {
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: (): DocumentVisibilityState => {
        return state;
      },
    });
    await act(async (): Promise<void> => {
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
  }

  afterEach(() => {
    delete (document as unknown as { visibilityState?: unknown })
      .visibilityState;
  });

  describe("while the tab is hidden", () => {
    test("a going run is not read while the tab is hidden; shown again, it is read at once, then on its interval", async () => {
      postMock.mockResolvedValue(runningResponse([eventAt(1)]) as never);

      renderPanel();
      await flush();
      await advanceFastPolls();
      expect(postMock).toHaveBeenCalledTimes(2);

      await setTabVisibility("hidden");
      await tick(10 * 60 * 1000);
      expect(postMock).toHaveBeenCalledTimes(2);

      await setTabVisibility("visible");
      expect(postMock).toHaveBeenCalledTimes(3);

      await advanceFastPolls();
      expect(postMock).toHaveBeenCalledTimes(4);
    });

    test("a settled card hidden for less than its interval waits out the rest of it once shown", async () => {
      postMock.mockResolvedValue(completedResponse() as never);

      renderPanel();
      await flush();

      await tick(10_000);
      await setTabVisibility("hidden");
      await tick(10_000);
      await setTabVisibility("visible");
      // Twenty seconds since the card looked: its next look is ten away.
      expect(postMock).toHaveBeenCalledTimes(1);

      await tick(9_999);
      expect(postMock).toHaveBeenCalledTimes(1);
      await tick(1);
      expect(postMock).toHaveBeenCalledTimes(2);
    });

    test("a card that opens in a hidden tab reads nothing until it is shown", async () => {
      postMock.mockResolvedValue(runningResponse([eventAt(1)]) as never);
      await setTabVisibility("hidden");

      renderPanel();
      await flush();
      await tick(60_000);

      expect(postMock).not.toHaveBeenCalled();
      expect(screen.queryByText("Investigating…")).toBeNull();

      await setTabVisibility("visible");
      await flush();

      expect(postMock).toHaveBeenCalledTimes(1);
      expect(screen.getByText("Investigating…")).toBeVisible();

      await advanceFastPolls();
      expect(postMock).toHaveBeenCalledTimes(2);
    });
  });

  describe("on a resolved incident", () => {
    test("a completed run is read once, and never again", async () => {
      postMock.mockResolvedValue(completedResponse() as never);

      renderPanel({ isRecordResolved: true });
      await flush();
      expect(screen.getByText("Completed")).toBeVisible();

      await tick(SETTLED_POLL_INTERVAL_MS * 20);
      expect(postMock).toHaveBeenCalledTimes(1);
      expect(jest.getTimerCount()).toBe(0);
    });

    test("a run still going is followed until it settles, then no more", async () => {
      postMock
        .mockResolvedValueOnce(runningResponse([eventAt(1)]) as never)
        .mockResolvedValueOnce(runningResponse([eventAt(1)]) as never)
        .mockResolvedValue(completedResponse() as never);

      renderPanel({ isRecordResolved: true });
      await flush();
      expect(screen.getByText("Investigating…")).toBeVisible();

      await advanceFastPolls(2);
      expect(postMock).toHaveBeenCalledTimes(3);
      expect(screen.getByText("Completed")).toBeVisible();

      await tick(SETTLED_POLL_INTERVAL_MS * 20);
      expect(postMock).toHaveBeenCalledTimes(3);
    });

    test("with no run, it looks briefly for one about to be queued, then no more", async () => {
      postMock.mockResolvedValue(noInvestigationResponse() as never);

      renderPanel({ isRecordResolved: true });
      await flush();
      await advanceFastPolls(4);
      expect(postMock).toHaveBeenCalledTimes(5);

      await tick(SETTLED_POLL_INTERVAL_MS * 20);
      expect(postMock).toHaveBeenCalledTimes(5);
    });

    test("an incident resolved while its card is open stops its settled watch, and one reopened takes it up again", async () => {
      postMock.mockResolvedValue(completedResponse() as never);

      const view: ReturnType<typeof render> = renderPanel();
      await flush();
      await tick(SETTLED_POLL_INTERVAL_MS);
      expect(postMock).toHaveBeenCalledTimes(2);

      view.rerender(
        <InvestigationPanel
          subjectType="incident"
          subjectId={INCIDENT_ID}
          isRecordResolved={true}
        />,
      );
      await flush();
      await tick(SETTLED_POLL_INTERVAL_MS * 10);
      expect(postMock).toHaveBeenCalledTimes(2);

      view.rerender(
        <InvestigationPanel
          subjectType="incident"
          subjectId={INCIDENT_ID}
          isRecordResolved={false}
        />,
      );
      await flush();
      await tick(SETTLED_POLL_INTERVAL_MS);
      expect(postMock).toHaveBeenCalledTimes(3);
    });

    test("an open incident keeps its settled watch, as before", async () => {
      postMock.mockResolvedValue(completedResponse() as never);

      renderPanel({ isRecordResolved: false });
      await flush();
      await tick(SETTLED_POLL_INTERVAL_MS);
      await tick(SETTLED_POLL_INTERVAL_MS);
      await tick(SETTLED_POLL_INTERVAL_MS);

      expect(postMock).toHaveBeenCalledTimes(4);
    });
  });

  describe("only what changed", () => {
    test("a going run's next look says what the card holds, and the events it is sent are added to the ones it has", async () => {
      postMock
        .mockResolvedValueOnce(
          runningResponse([eventAt(1), eventAt(2)]) as never,
        )
        .mockResolvedValueOnce(
          eventsSinceResponse({ after: 2, events: [eventAt(3)] }) as never,
        )
        .mockResolvedValue(
          eventsSinceResponse({ after: 3, events: [] }) as never,
        );

      renderPanel();
      await flush();

      // The first look holds nothing, so it asks for the run whole.
      expect(postRequestAt(0).data).toEqual({
        incidentId: INCIDENT_ID.toString(),
      });
      expect(sequencesShown()).toEqual([1, 2]);

      await advanceFastPolls();

      expect(postRequestAt(1).data).toEqual({
        incidentId: INCIDENT_ID.toString(),
        held: {
          runId: RUN_ID,
          runStatus: AIRunStatus.Running,
          lastEventSequence: 2,
        },
      });
      expect(sequencesShown()).toEqual([1, 2, 3]);
      expect(hasEarlierEventsShown()).toBe(false);

      await advanceFastPolls();

      // Nothing new: the card keeps what it has, and asks after its newest.
      expect(heldSentAt(2)).toEqual({
        runId: RUN_ID,
        runStatus: AIRunStatus.Running,
        lastEventSequence: 3,
      });
      expect(sequencesShown()).toEqual([1, 2, 3]);
      expect(screen.getByText("Investigating…")).toBeVisible();
    });

    test("an event it already holds is not shown twice", async () => {
      postMock
        .mockResolvedValueOnce(
          runningResponse([eventAt(1), eventAt(2)]) as never,
        )
        .mockResolvedValue(
          eventsSinceResponse({
            after: 2,
            events: [eventAt(2), eventAt(3)],
          }) as never,
        );

      renderPanel();
      await flush();
      await advanceFastPolls();

      expect(sequencesShown()).toEqual([1, 2, 3]);
    });

    test("past the 500 events it is ever sent, the card keeps the newest 500 and says earlier ones were left out", async () => {
      const first500: Array<JSONObject> = Array.from(
        { length: 500 },
        (_: unknown, index: number): JSONObject => {
          return eventAt(index + 1);
        },
      );
      postMock
        .mockResolvedValueOnce(runningResponse(first500) as never)
        .mockResolvedValue(
          eventsSinceResponse({
            after: 500,
            events: [eventAt(501), eventAt(502)],
          }) as never,
        );

      renderPanel();
      await flush();
      expect(hasEarlierEventsShown()).toBe(false);

      await advanceFastPolls();

      const shown: Array<number | undefined> = sequencesShown();
      expect(shown).toHaveLength(500);
      expect(shown[0]).toBe(3);
      expect(shown[499]).toBe(502);
      expect(hasEarlierEventsShown()).toBe(true);
    });

    test("a server that sends the run whole is read whole, as before", async () => {
      postMock
        .mockResolvedValueOnce(
          runningResponse([eventAt(1), eventAt(2)]) as never,
        )
        .mockResolvedValue(
          runningResponse([eventAt(1), eventAt(2), eventAt(3)]) as never,
        );

      renderPanel();
      await flush();
      await advanceFastPolls();

      expect(sequencesShown()).toEqual([1, 2, 3]);
    });

    test("a new run is taken whole, and the next look names it", async () => {
      postMock
        .mockResolvedValueOnce(runningResponse([eventAt(1)]) as never)
        .mockResolvedValueOnce(
          successfulResponse(
            investigationPayload({
              status: AIRunStatus.Running,
              runId: NEXT_RUN_ID,
              events: [eventAt(7)],
            }),
          ) as never,
        )
        .mockResolvedValue(
          eventsSinceResponse({
            after: 7,
            events: [],
            runId: NEXT_RUN_ID,
          }) as never,
        );

      renderPanel();
      await flush();
      await advanceFastPolls();

      expect(sequencesShown()).toEqual([7]);

      await advanceFastPolls();

      expect(heldSentAt(2)).toEqual({
        runId: NEXT_RUN_ID,
        runStatus: AIRunStatus.Running,
        lastEventSequence: 7,
      });
      expect(sequencesShown()).toEqual([7]);
    });

    test("an answer that does not fit what the card holds is not drawn, and the next look asks for the run whole", async () => {
      postMock
        .mockResolvedValueOnce(
          runningResponse([eventAt(1), eventAt(2)]) as never,
        )
        // Events since, of a run the card does not hold.
        .mockResolvedValueOnce(
          eventsSinceResponse({
            after: 2,
            events: [eventAt(9)],
            runId: NEXT_RUN_ID,
          }) as never,
        )
        .mockResolvedValue(
          runningResponse([eventAt(1), eventAt(2), eventAt(3)]) as never,
        );

      renderPanel();
      await flush();
      await advanceFastPolls();

      expect(sequencesShown()).toEqual([1, 2]);

      await advanceFastPolls();

      expect(postRequestAt(2).data).toEqual({
        incidentId: INCIDENT_ID.toString(),
      });
      expect(sequencesShown()).toEqual([1, 2, 3]);
    });

    test("the report the card shows is kept - its TL;DR, its sections and its evidence - when the server says it is unchanged", async () => {
      const unchangedPayload: JSONObject = investigationPayload({
        status: AIRunStatus.Completed,
        codeFixRecommendation: AIRunCodeFixRecommendation.Recommended,
        completedAt: COMPLETED_AT,
        toolCallCount: 2,
        totalTokens: 1234,
      });
      delete unchangedPayload["analysisMarkdown"];
      unchangedPayload["events"] = [];
      unchangedPayload["eventsAfterSequence"] = 1;
      unchangedPayload["isReportUnchanged"] = true;
      postMock
        .mockResolvedValueOnce(
          structuredResponse({ analysisTldr: TLDR }) as never,
        )
        .mockResolvedValue(successfulResponse(unchangedPayload) as never);

      renderPanel();
      await flush();
      expect(screen.getByText(TLDR)).toBeVisible();

      await tick(SETTLED_POLL_INTERVAL_MS);

      expect(postMock).toHaveBeenCalledTimes(2);
      expect(heldSentAt(1)).toEqual({
        runId: RUN_ID,
        runStatus: AIRunStatus.Completed,
        lastEventSequence: 1,
        hasReport: true,
      });
      expect(screen.getByText("Completed")).toBeVisible();
      expect(screen.getByText(TLDR)).toBeVisible();
      expect(
        screen.getByRole("region", { name: "Investigation report" }),
      ).toHaveTextContent("Most likely root cause");

      openDetails();
      expect(within(evidenceList()).getAllByRole("listitem")).toHaveLength(2);
      expect(sequencesShown()).toEqual([1]);

      await tick(SETTLED_POLL_INTERVAL_MS);
      expect(heldSentAt(2)).toEqual(heldSentAt(1));
    });

    test("a report it does not hold yet is never said to be held", async () => {
      postMock
        .mockResolvedValueOnce(
          completedResponse({
            analysisMarkdown: null,
            isAnalysisPending: true,
          }) as never,
        )
        .mockResolvedValue(completedResponse() as never);

      renderPanel();
      await flush();
      await advanceFastPolls();

      expect(heldSentAt(1)).toEqual({
        runId: RUN_ID,
        runStatus: AIRunStatus.Completed,
        lastEventSequence: 1,
      });
      expect(screen.getByTestId("investigation-markdown")).toHaveTextContent(
        "The database connection pool was exhausted.",
      );
    });

    test("another incident's card starts holding nothing", async () => {
      postMock.mockResolvedValue(runningResponse([eventAt(1)]) as never);
      const secondIncidentId: ObjectID = new ObjectID(
        "66666666-6666-4666-8666-666666666666",
      );

      const view: ReturnType<typeof render> = renderPanel();
      await flush();
      await advanceFastPolls();
      expect(heldSentAt(1)).toBeDefined();

      view.rerender(
        <InvestigationPanel
          subjectType="incident"
          subjectId={secondIncidentId}
        />,
      );
      await flush();

      expect(postRequestAt(2).data).toEqual({
        incidentId: secondIncidentId.toString(),
      });
    });
  });
});
