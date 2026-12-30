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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import {
  CLOSED_LOOP_AUTONOMY_LANES_TEST_ID,
  CLOSED_LOOP_FUNNEL_TEST_ID,
  CLOSED_LOOP_MORE_SETTINGS_TEST_ID,
  CLOSED_LOOP_PENDING_APPROVALS_TEST_ID,
  SAFETY_GUARDS_PLACE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AI/ClosedLoop/ClosedLoopOverviewCopy";
import ClosedLoopOverviewView, {
  ClosedLoopOverviewRoutes,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AI/ClosedLoop/ClosedLoopOverviewView";
import ClosedLoopOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/AIInsights/ClosedLoopOverview";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Project from "../../../Models/DatabaseModels/Project";
import { AutonomyTrustLevel } from "../../../Types/AI/AutonomyTrustLevel";
import {
  CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH,
  CLOSED_LOOP_OVERVIEW_SUMMARY_PATH,
  ClosedLoopAutonomyAdjustmentResponse,
  ClosedLoopAutonomyLaneSummary,
  ClosedLoopAutonomyLevel,
  ClosedLoopOverviewData,
  ClosedLoopPendingApprovalItem,
  ClosedLoopSandboxMode,
  parseClosedLoopAutonomyLane,
  parseClosedLoopOverviewData,
} from "../../../Types/AI/ClosedLoopOverview";
import CodeFixTaskType from "../../../Types/AI/CodeFixTaskType";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalEngine,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
} from "../../../Types/Approval/UnifiedApproval";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Toast from "../../../UI/Utils/Toast";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import type { Mock } from "jest-mock";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

const TEST_ROUTES: ClosedLoopOverviewRoutes = {
  insights: new Route(`/dashboard/${PROJECT_ID}/ai/insights`),
  codeTasks: new Route(`/dashboard/${PROJECT_ID}/code`),
  aiResults: new Route(`/dashboard/${PROJECT_ID}/settings/ai/results`),
  repositories: new Route(`/dashboard/${PROJECT_ID}/code/repositories`),
  insightsSettings: new Route(`/dashboard/${PROJECT_ID}/ai/insights/settings`),
  projectAiSettings: new Route(`/dashboard/${PROJECT_ID}/settings/ai`),
  slos: new Route(`/dashboard/${PROJECT_ID}/slos`),
};

function makePendingApproval(
  overrides?: Partial<ClosedLoopPendingApprovalItem>,
): ClosedLoopPendingApprovalItem {
  return {
    id: "AutoRemediation:55555555-5555-4555-8555-555555555555",
    engine: UnifiedApprovalEngine.AutoRemediation,
    engineLabel: "Auto-Remediation",
    sourceRecordId: "55555555-5555-4555-8555-555555555555",
    title: "Restart degraded checkout pods",
    summary: "Error rate exceeded 5% after recent release.",
    riskLevel: UnifiedApprovalRiskLevel.High,
    status: UnifiedApprovalStatus.AwaitingSecondApproval,
    requiredApprovals: 2,
    receivedApprovals: 1,
    planFingerprint: "fp1234567890abcd",
    createdAt: "2026-12-07T17:00:00.000Z",
    deepLinkPath: `/dashboard/${PROJECT_ID}/incidents/66666666-6666-4666-8666-666666666666`,
    canCurrentUserApprove: true,
    ...overrides,
  };
}

function makeLane(
  overrides?: Partial<ClosedLoopAutonomyLaneSummary>,
): ClosedLoopAutonomyLaneSummary {
  return {
    taskType: CodeFixTaskType.ImproveLogging,
    label: "Logging Hygiene",
    earnedLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
    activeLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
    heldLevel: null,
    verifiedStreak: 22,
    sampleCount: 22,
    verifiedCount: 22,
    regressedCount: 0,
    verifiedRatePercent: 100,
    acceptanceRatePercent: 100,
    isDemoted: false,
    demotionReason: null,
    nextLevel: null,
    nextLevelSummary: null,
    requirementsMet: 1,
    requirementsTotal: 1,
    canLoosen: false,
    canTighten: true,
    ...overrides,
  };
}

function makeOverviewData(
  overrides?: Partial<ClosedLoopOverviewData>,
): ClosedLoopOverviewData {
  return {
    projectId: PROJECT_ID,
    generatedAt: "2026-12-07T18:00:00.000Z",
    windowDays: 90,
    canManageAutonomy: true,
    pendingApprovals: [],
    pendingApprovalsTotalCount: 0,
    funnel: {
      windowDays: 90,
      detected: 18,
      fixed: 22,
      openFixes: 3,
      verifiedInProduction: 20,
      regressedInProduction: 2,
      lessonsLearned: 7,
      verificationRatePercent: 91,
    },
    autonomyLanes: [
      makeLane(),
      makeLane({
        taskType: CodeFixTaskType.FixException,
        label: "Exception Fixes",
        earnedLevel: AutonomyTrustLevel.Manual,
        activeLevel: AutonomyTrustLevel.Manual,
        verifiedStreak: 1,
        sampleCount: 2,
        verifiedCount: 1,
        regressedCount: 0,
        verifiedRatePercent: 100,
        acceptanceRatePercent: 100,
        isDemoted: false,
        nextLevel: AutonomyTrustLevel.AutoPullRequest,
        nextLevelSummary:
          "Need at least 3 decided pull requests for Level 1 (currently 2/3).",
        requirementsMet: 2,
        requirementsTotal: 3,
        canLoosen: false,
        canTighten: true,
      }),
    ],
    advancedSettings: {
      projectAiEnabled: true,
      sloDeploymentsAllowed: true,
      frozenSloCount: 0,
      evaluatedSloCount: 4,
      activePolicyRuleCount: 3,
      autoRemediationRuleCount: 2,
      connectedRepositoryCount: 2,
      productionReviewEnabledRepositoryCount: 1,
      sandboxMode: "isolated-container",
      sandboxRuntimeLabel: "Docker",
    },
    degradedSources: [],
    ...overrides,
  };
}

/*
 * A kind of fix as the server words it once it earned Level 3, at which
 * OneUptime would merge its pull requests, and may or may not be set to it.
 */
function makeLevel3Answer(isSetToMerge: boolean): JSONObject {
  return {
    ...makeLane(),
    earnedLevel: AutonomyTrustLevel.AutoMergeCanary,
    earnedLevelLabel: "Level 3: Policy-Gated Auto-Merge into Canary",
    activeLevel: isSetToMerge
      ? AutonomyTrustLevel.AutoMergeCanary
      : AutonomyTrustLevel.AutoPullRequestWithCiRepair,
    activeLevelLabel: isSetToMerge
      ? "Level 3: Policy-Gated Auto-Merge into Canary"
      : "Level 2: Auto-PR + CI Self-Repair",
    isAllowlisted: true,
    isOptedIn: isSetToMerge,
    canLoosen: !isSetToMerge,
  } as unknown as JSONObject;
}

/*
 * A kind of fix as the server words it at Level 2, on its way to Level 3.
 */
function makeOnTheWayToLevel3Answer(): JSONObject {
  return {
    ...makeLane(),
    nextLevel: AutonomyTrustLevel.AutoMergeCanary,
    nextLevelLabel: "Level 3: Policy-Gated Auto-Merge into Canary",
    nextLevelSummary:
      "Need at least 20 decided pull requests for Level 3 (currently 12/20).",
    requirementsMet: 6,
    requirementsTotal: 8,
  } as unknown as JSONObject;
}

describe("ClosedLoopOverviewView", () => {
  beforeEach(() => {
    window.history.replaceState(
      null,
      "",
      `/dashboard/${PROJECT_ID}/ai/insights/autonomy`,
    );
    Toast.dismissAll();
  });

  afterEach(() => {
    cleanup();
    Toast.dismissAll();
    jest.restoreAllMocks();
  });

  test("hides pending approvals strip cleanly when there are zero pending approvals", () => {
    const onAdjust: Mock<
      (
        lane: ClosedLoopAutonomyLaneSummary,
        targetLevel: ClosedLoopAutonomyLevel,
      ) => void
    > = jest.fn();
    const onDecide: Mock<
      (
        item: ClosedLoopPendingApprovalItem,
        action: UnifiedApprovalDecisionAction,
      ) => void
    > = jest.fn();

    render(
      <MemoryRouter>
        <ClosedLoopOverviewView
          data={makeOverviewData({
            pendingApprovals: [],
            pendingApprovalsTotalCount: 0,
          })}
          routes={TEST_ROUTES}
          onAdjustAutonomy={onAdjust}
          onDecideApproval={onDecide}
        />
      </MemoryRouter>,
    );

    expect(
      screen.queryByTestId(CLOSED_LOOP_PENDING_APPROVALS_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("renders pending approvals strip at top when > 0 and wires Approve, Dismiss, and Open link", () => {
    const onAdjust: Mock<
      (
        lane: ClosedLoopAutonomyLaneSummary,
        targetLevel: ClosedLoopAutonomyLevel,
      ) => void
    > = jest.fn();
    const onDecide: Mock<
      (
        item: ClosedLoopPendingApprovalItem,
        action: UnifiedApprovalDecisionAction,
      ) => void
    > = jest.fn();

    const actionable: ClosedLoopPendingApprovalItem = makePendingApproval();
    const blocked: ClosedLoopPendingApprovalItem = makePendingApproval({
      id: "PublicNote:77777777-7777-4777-8777-777777777777",
      engine: UnifiedApprovalEngine.PublicNote,
      engineLabel: "Public Note",
      sourceRecordId: "77777777-7777-4777-8777-777777777777",
      title: "Publish status update",
      canCurrentUserApprove: false,
      cannotApproveReason: "You already approved this request.",
      requiresDismissReason: true,
    });

    render(
      <MemoryRouter>
        <ClosedLoopOverviewView
          data={makeOverviewData({
            pendingApprovals: [actionable, blocked],
            pendingApprovalsTotalCount: 2,
          })}
          routes={TEST_ROUTES}
          onAdjustAutonomy={onAdjust}
          onDecideApproval={onDecide}
        />
      </MemoryRouter>,
    );

    const strip: HTMLElement = screen.getByTestId(
      CLOSED_LOOP_PENDING_APPROVALS_TEST_ID,
    );
    expect(strip).toBeInTheDocument();
    const actionableRow: HTMLElement = within(strip).getByTestId(
      `closed-loop-approval-item-${actionable.id}`,
    );
    expect(
      within(actionableRow).getByText("Restart degraded checkout pods"),
    ).toBeInTheDocument();
    expect(
      within(actionableRow).getByText("1/2 approvals"),
    ).toBeInTheDocument();
    expect(
      within(strip).getByText("You already approved this request."),
    ).toBeInTheDocument();

    fireEvent.click(
      within(strip).getByTestId(`closed-loop-approve-${actionable.id}`),
    );
    expect(onDecide).toHaveBeenCalledWith(
      actionable,
      UnifiedApprovalDecisionAction.Approve,
    );

    fireEvent.click(
      within(strip).getByTestId(`closed-loop-dismiss-${actionable.id}`),
    );
    expect(onDecide).toHaveBeenCalledWith(
      actionable,
      UnifiedApprovalDecisionAction.Dismiss,
    );

    // Blocked item offers no Approve/Dismiss buttons, only Open link.
    expect(
      within(strip).queryByTestId(`closed-loop-approve-${blocked.id}`),
    ).not.toBeInTheDocument();
    expect(
      within(strip).getByTestId(`closed-loop-approval-open-${blocked.id}`),
    ).toHaveAttribute("href", blocked.deepLinkPath);
  });

  test("renders 4-step Closed-Loop Funnel with real counts, honest empty figures, and drill-down links", () => {
    const onAdjust: Mock<
      (
        lane: ClosedLoopAutonomyLaneSummary,
        targetLevel: ClosedLoopAutonomyLevel,
      ) => void
    > = jest.fn();
    const onDecide: Mock<
      (
        item: ClosedLoopPendingApprovalItem,
        action: UnifiedApprovalDecisionAction,
      ) => void
    > = jest.fn();

    render(
      <MemoryRouter>
        <ClosedLoopOverviewView
          data={makeOverviewData()}
          routes={TEST_ROUTES}
          onAdjustAutonomy={onAdjust}
          onDecideApproval={onDecide}
        />
      </MemoryRouter>,
    );

    const funnel: HTMLElement = screen.getByTestId(CLOSED_LOOP_FUNNEL_TEST_ID);
    expect(
      within(funnel).getByTestId("closed-loop-funnel-detected-count"),
    ).toHaveTextContent("18");
    expect(
      within(funnel).getByTestId("closed-loop-funnel-fixed-count"),
    ).toHaveTextContent("22");
    expect(
      within(funnel).getByTestId("closed-loop-funnel-verified-count"),
    ).toHaveTextContent("20");
    expect(
      within(funnel).getByTestId("closed-loop-funnel-lessons-count"),
    ).toHaveTextContent("7");
    expect(
      within(funnel).getByTestId("closed-loop-verification-rate-pill"),
    ).toHaveTextContent("91% verified");

    expect(
      within(funnel).getByTestId("closed-loop-funnel-detected-link"),
    ).toHaveAttribute("href", TEST_ROUTES.insights.toString());
    expect(
      within(funnel).getByTestId("closed-loop-funnel-fixed-link"),
    ).toHaveAttribute("href", TEST_ROUTES.codeTasks.toString());
    expect(
      within(funnel).getByTestId("closed-loop-funnel-verified-link"),
    ).toHaveAttribute("href", TEST_ROUTES.aiResults.toString());
    expect(
      within(funnel).getByTestId("closed-loop-funnel-lessons-link"),
    ).toHaveAttribute("href", TEST_ROUTES.repositories.toString());

    cleanup();

    // Unpermitted / null funnel counts draw EmptyFigure instead of 0.
    render(
      <MemoryRouter>
        <ClosedLoopOverviewView
          data={makeOverviewData({
            funnel: {
              windowDays: 90,
              detected: null,
              fixed: null,
              openFixes: null,
              verifiedInProduction: null,
              regressedInProduction: null,
              lessonsLearned: null,
              verificationRatePercent: null,
            },
          })}
          routes={TEST_ROUTES}
          onAdjustAutonomy={onAdjust}
          onDecideApproval={onDecide}
        />
      </MemoryRouter>,
    );

    expect(
      screen.getByText("Waiting for production verdicts"),
    ).toBeInTheDocument();
    expect(screen.getAllByTestId("empty-figure")).toHaveLength(4);
  });

  test("renders per-lane earned autonomy badges, tightens/loosens within bounds, and locks unearned or demoted lanes", () => {
    const onAdjust: Mock<
      (
        lane: ClosedLoopAutonomyLaneSummary,
        targetLevel: ClosedLoopAutonomyLevel,
      ) => void
    > = jest.fn();
    const onDecide: Mock<
      (
        item: ClosedLoopPendingApprovalItem,
        action: UnifiedApprovalDecisionAction,
      ) => void
    > = jest.fn();

    const earnedLane: ClosedLoopAutonomyLaneSummary = makeLane({
      activeLevel: AutonomyTrustLevel.AutoPullRequest,
      heldLevel: AutonomyTrustLevel.AutoPullRequest,
      canLoosen: true,
    });
    const demotedLane: ClosedLoopAutonomyLaneSummary = makeLane({
      taskType: CodeFixTaskType.ImproveTracing,
      label: "Tracing Hygiene",
      earnedLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      activeLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      isDemoted: true,
      demotionReason: "Instantly demoted after regression on PR #404.",
      canLoosen: false,
      canTighten: true,
    });
    const manualLane: ClosedLoopAutonomyLaneSummary = makeLane({
      taskType: CodeFixTaskType.FixException,
      label: "Exception Fixes",
      earnedLevel: AutonomyTrustLevel.Manual,
      activeLevel: AutonomyTrustLevel.Manual,
      verifiedStreak: 0,
      sampleCount: 1,
      verifiedCount: 0,
      verifiedRatePercent: null,
      nextLevel: AutonomyTrustLevel.AutoPullRequest,
      nextLevelSummary: "Need at least 3 decided pull requests for Level 1.",
      requirementsMet: 1,
      requirementsTotal: 3,
      canLoosen: false,
      canTighten: true,
    });

    render(
      <MemoryRouter>
        <ClosedLoopOverviewView
          data={makeOverviewData({
            autonomyLanes: [earnedLane, demotedLane, manualLane],
          })}
          routes={TEST_ROUTES}
          onAdjustAutonomy={onAdjust}
          onDecideApproval={onDecide}
        />
      </MemoryRouter>,
    );

    const lanesSection: HTMLElement = screen.getByTestId(
      CLOSED_LOOP_AUTONOMY_LANES_TEST_ID,
    );

    // Earned Level 2, held at Level 1: Tighten -> Level 0, Loosen -> Level 2.
    fireEvent.click(
      within(lanesSection).getByTestId(
        `closed-loop-tighten-${CodeFixTaskType.ImproveLogging}`,
      ),
    );
    expect(onAdjust).toHaveBeenLastCalledWith(
      earnedLane,
      AutonomyTrustLevel.Manual,
    );

    fireEvent.click(
      within(lanesSection).getByTestId(
        `closed-loop-loosen-${CodeFixTaskType.ImproveLogging}`,
      ),
    );
    expect(onAdjust).toHaveBeenLastCalledWith(
      earnedLane,
      AutonomyTrustLevel.AutoPullRequestWithCiRepair,
    );

    // Demoted lane shows Demoted pill and disables Loosen.
    expect(
      within(lanesSection).getByTestId(
        `closed-loop-lane-demoted-pill-${CodeFixTaskType.ImproveTracing}`,
      ),
    ).toHaveTextContent("Demoted");
    expect(
      within(lanesSection).getByTestId(
        `closed-loop-lane-demotion-${CodeFixTaskType.ImproveTracing}`,
      ),
    ).toHaveTextContent("PR #404");
    expect(
      within(lanesSection).getByTestId(
        `closed-loop-loosen-${CodeFixTaskType.ImproveTracing}`,
      ),
    ).toBeDisabled();

    /*
     * Nobody holds the lane that earned no level: Tighten holds it at Level
     * 0, and there is nothing to loosen.
     */
    expect(
      within(lanesSection).getByTestId(
        `closed-loop-lane-level-${CodeFixTaskType.FixException}`,
      ),
    ).toHaveTextContent(/^Level 0: Manual$/);
    fireEvent.click(
      within(lanesSection).getByTestId(
        `closed-loop-tighten-${CodeFixTaskType.FixException}`,
      ),
    );
    expect(onAdjust).toHaveBeenLastCalledWith(
      manualLane,
      AutonomyTrustLevel.Manual,
    );
    expect(
      within(lanesSection).getByTestId(
        `closed-loop-loosen-${CodeFixTaskType.FixException}`,
      ),
    ).toBeDisabled();
  });

  /*
   * People let go of what they hold whatever it earned, and also after a
   * regression: a held kind of fix gets few pull requests, so it soon has no
   * level left to be raised to (#19537).
   */
  test.each([
    [AutonomyTrustLevel.Manual, "Held at Level 0: Manual", false],
    [AutonomyTrustLevel.AutoPullRequest, "Held at Level 1: Auto-PR", true],
  ] as Array<[ClosedLoopAutonomyLevel, string, boolean]>)(
    "held at Level %s without a level of its own: it says so, and Loosen lets go of it",
    (
      heldLevel: ClosedLoopAutonomyLevel,
      words: string,
      canTighten: boolean,
    ) => {
      const onAdjust: Mock<
        (
          lane: ClosedLoopAutonomyLaneSummary,
          targetLevel: ClosedLoopAutonomyLevel,
        ) => void
      > = jest.fn();
      const held: ClosedLoopAutonomyLaneSummary = makeLane({
        earnedLevel: AutonomyTrustLevel.Manual,
        activeLevel: AutonomyTrustLevel.Manual,
        heldLevel,
        nextLevel: AutonomyTrustLevel.AutoPullRequest,
        isDemoted: true,
        demotionReason: "Instantly demoted after regression on PR #404.",
        canLoosen: true,
        canTighten,
      });

      render(
        <MemoryRouter>
          <ClosedLoopOverviewView
            data={makeOverviewData({ autonomyLanes: [held] })}
            routes={TEST_ROUTES}
            onAdjustAutonomy={onAdjust}
            onDecideApproval={jest.fn()}
          />
        </MemoryRouter>,
      );

      const lane: HTMLElement = screen.getByTestId(
        `closed-loop-lane-${held.taskType}`,
      );
      expect(
        within(lane).getByTestId(`closed-loop-lane-level-${held.taskType}`)
          .textContent,
      ).toBe(words);
      expect(
        within(lane)
          .getByTestId(`closed-loop-tighten-${held.taskType}`)
          .hasAttribute("disabled"),
      ).toBe(!canTighten);

      fireEvent.click(
        within(lane).getByTestId(`closed-loop-loosen-${held.taskType}`),
      );
      expect(onAdjust).toHaveBeenLastCalledWith(held, heldLevel + 1);
    },
  );

  /*
   * No part of OneUptime merges a pull request, so the page offers no level,
   * switch or state that says it does (#19539).
   */
  test("Level 2 is the highest level: nothing on the page says that OneUptime merges", () => {
    const answers: Array<[CodeFixTaskType, JSONObject]> = [
      [CodeFixTaskType.ImproveLogging, makeLevel3Answer(false)],
      [CodeFixTaskType.ImproveTracing, makeLevel3Answer(true)],
      [CodeFixTaskType.FixException, makeOnTheWayToLevel3Answer()],
    ];
    const data: ClosedLoopOverviewData | null = parseClosedLoopOverviewData({
      ...makeOverviewData(),
      autonomyLanes: answers.map(
        ([taskType, answer]: [CodeFixTaskType, JSONObject]): JSONObject => {
          return { ...answer, taskType };
        },
      ),
      advancedSettings: {
        ...makeOverviewData().advancedSettings,
        projectAutoMergeOptIn: true,
        optedInTaskTypes: [CodeFixTaskType.ImproveTracing],
      },
    });
    expect(data).not.toBeNull();

    render(
      <MemoryRouter>
        <ClosedLoopOverviewView
          data={data!}
          routes={TEST_ROUTES}
          onAdjustAutonomy={jest.fn()}
          onDecideApproval={jest.fn()}
        />
      </MemoryRouter>,
    );

    for (const [taskType] of answers) {
      const lane: HTMLElement = screen.getByTestId(
        `closed-loop-lane-${taskType}`,
      );
      expect(
        within(lane).getByTestId(`closed-loop-lane-level-${taskType}`),
      ).toHaveTextContent(/^Level 2: Auto-PR \+ CI Self-Repair$/);
      expect(
        within(lane).getByText("Top earned level reached."),
      ).toBeInTheDocument();
      expect(
        within(lane).getByTestId(`closed-loop-tighten-${taskType}`),
      ).toBeEnabled();
      expect(
        within(lane).getByTestId(`closed-loop-loosen-${taskType}`),
      ).toBeDisabled();
    }

    const moreSettings: HTMLElement = screen.getByTestId(
      CLOSED_LOOP_MORE_SETTINGS_TEST_ID,
    );
    fireEvent.click(
      within(moreSettings).getByRole("button", { name: /More settings/i }),
    );
    expect(
      within(moreSettings).getByTestId("closed-loop-slo-gate-pill"),
    ).toBeInTheDocument();

    const view: HTMLElement = screen.getByTestId("closed-loop-overview-view");
    expect(within(view).queryAllByRole("switch")).toHaveLength(0);
    expect(view).not.toHaveTextContent(/auto-merge|level 3/i);
  });

  test("keeps More settings collapsed by default, expands on click, and opens automatically at #safety-guards anchor", () => {
    const onAdjust: Mock<
      (
        lane: ClosedLoopAutonomyLaneSummary,
        targetLevel: ClosedLoopAutonomyLevel,
      ) => void
    > = jest.fn();
    const onDecide: Mock<
      (
        item: ClosedLoopPendingApprovalItem,
        action: UnifiedApprovalDecisionAction,
      ) => void
    > = jest.fn();

    render(
      <MemoryRouter>
        <ClosedLoopOverviewView
          data={makeOverviewData({
            advancedSettings: {
              projectAiEnabled: true,
              sloDeploymentsAllowed: false,
              frozenSloCount: 2,
              evaluatedSloCount: 5,
              activePolicyRuleCount: 4,
              autoRemediationRuleCount: 2,
              connectedRepositoryCount: 3,
              productionReviewEnabledRepositoryCount: 2,
              sandboxMode: "isolated-container",
              sandboxRuntimeLabel: "gVisor",
            },
          })}
          routes={TEST_ROUTES}
          onAdjustAutonomy={onAdjust}
          onDecideApproval={onDecide}
        />
      </MemoryRouter>,
    );

    const moreSettings: HTMLElement = screen.getByTestId(
      CLOSED_LOOP_MORE_SETTINGS_TEST_ID,
    );
    const foldToggle: HTMLElement = within(moreSettings).getByRole("button", {
      name: /More settings/i,
    });
    // Folded by default!
    expect(foldToggle).toHaveAttribute("aria-expanded", "false");
    expect(within(foldToggle).getByText(/Safety Guards/i)).toBeInTheDocument();
    expect(within(foldToggle).getByText("2 SLOs frozen")).toBeInTheDocument();

    // Clicking expands the fold.
    fireEvent.click(foldToggle);
    expect(foldToggle).toHaveAttribute("aria-expanded", "true");
    expect(
      within(moreSettings).getByTestId("closed-loop-slo-gate-pill"),
    ).toHaveTextContent("2 SLOs frozen");
    expect(
      within(moreSettings).getByTestId("closed-loop-sandbox-pill"),
    ).toHaveTextContent("Isolated container");
    expect(
      within(moreSettings).getByTestId("closed-loop-related-link-slos"),
    ).toHaveAttribute("href", TEST_ROUTES.slos.toString());

    cleanup();

    // Opening directly at the card anchor (#safety-guards) opens the fold immediately.
    window.history.replaceState(null, "", `#${SAFETY_GUARDS_PLACE}`);

    render(
      <MemoryRouter>
        <ClosedLoopOverviewView
          data={makeOverviewData()}
          routes={TEST_ROUTES}
          onAdjustAutonomy={onAdjust}
          onDecideApproval={onDecide}
        />
      </MemoryRouter>,
    );

    const anchoredSection: HTMLElement = screen.getByTestId(
      CLOSED_LOOP_MORE_SETTINGS_TEST_ID,
    );
    const anchoredToggle: HTMLElement = within(anchoredSection).getByRole(
      "button",
      { name: /More settings/i },
    );
    expect(anchoredToggle).toHaveAttribute("aria-expanded", "true");
  });

  /*
   * The project's AI switch, as the overview read it: Enabled, Paused - or
   * Unknown when the read failed, which is never said to be Enabled, beside
   * the notice that some signals could not be read (#13481).
   */
  test.each([
    [true, "Enabled", []],
    [false, "Paused", []],
    [null, "Unknown", ["project-ai"]],
  ] as Array<[boolean | null, string, Array<string>]>)(
    "the project's AI switch read as %s: %s",
    (
      projectAiEnabled: boolean | null,
      words: string,
      degradedSources: Array<string>,
    ) => {
      const data: ClosedLoopOverviewData = makeOverviewData({
        degradedSources,
      });

      render(
        <MemoryRouter>
          <ClosedLoopOverviewView
            data={{
              ...data,
              advancedSettings: { ...data.advancedSettings, projectAiEnabled },
            }}
            routes={TEST_ROUTES}
            onAdjustAutonomy={jest.fn()}
            onDecideApproval={jest.fn()}
          />
        </MemoryRouter>,
      );

      const moreSettings: HTMLElement = screen.getByTestId(
        CLOSED_LOOP_MORE_SETTINGS_TEST_ID,
      );
      fireEvent.click(
        within(moreSettings).getByRole("button", { name: /More settings/i }),
      );

      expect(
        within(moreSettings).getByTestId("closed-loop-project-ai-pill"),
      ).toHaveTextContent(words);
      expect(screen.queryByTestId("closed-loop-degraded-notice") !== null).toBe(
        projectAiEnabled === null,
      );
    },
  );

  // Opens More settings, where the safety guards are, and hands it back.
  function openMoreSettings(): HTMLElement {
    const moreSettings: HTMLElement = screen.getByTestId(
      CLOSED_LOOP_MORE_SETTINGS_TEST_ID,
    );
    fireEvent.click(
      within(moreSettings).getByRole("button", { name: /More settings/i }),
    );

    return moreSettings;
  }

  /*
   * The guardrail rules, as the overview counted them - or Unknown when the
   * AI rules could not be counted, never "0 rules", beside the notice that
   * some signals could not be read (#13507).
   */
  test.each([
    [3, "3 rules", []],
    [1, "1 rule", []],
    [0, "0 rules", []],
    [null, "Unknown", ["auto-remediation-rules"]],
  ] as Array<[number | null, string, Array<string>]>)(
    "the guardrail rules counted as %s: %s",
    (count: number | null, words: string, degradedSources: Array<string>) => {
      const data: ClosedLoopOverviewData = makeOverviewData({
        degradedSources,
      });

      render(
        <MemoryRouter>
          <ClosedLoopOverviewView
            data={{
              ...data,
              advancedSettings: {
                ...data.advancedSettings,
                activePolicyRuleCount: count,
                autoRemediationRuleCount: count,
              },
            }}
            routes={TEST_ROUTES}
            onAdjustAutonomy={jest.fn()}
            onDecideApproval={jest.fn()}
          />
        </MemoryRouter>,
      );

      const moreSettings: HTMLElement = openMoreSettings();

      expect(
        within(moreSettings).getByTestId("closed-loop-policy-rules"),
      ).toHaveTextContent(new RegExp(`^${words}$`));
      expect(screen.queryByTestId("closed-loop-degraded-notice") !== null).toBe(
        count === null,
      );
    },
  );

  /*
   * The Runners' sandbox, as the overview read it - or Unknown when the
   * Runners could not be read, never Not configured, beside the notice that
   * some signals could not be read (#13507). Only an isolated one names its
   * runtime.
   */
  test.each([
    ["isolated-container", "Docker", "Isolated container", "Docker", []],
    ["host", "Host Process", "Host process", null, []],
    ["unconfigured", "Not configured", "Not configured", null, []],
    ["unknown", "Runner reported no sandbox status", "Unknown", null, []],
    [null, null, "Unknown", null, ["runners"]],
  ] as Array<
    [
      ClosedLoopSandboxMode | null,
      string | null,
      string,
      string | null,
      Array<string>,
    ]
  >)(
    "the Runners' sandbox read as %s: shown as its own words",
    (
      sandboxMode: ClosedLoopSandboxMode | null,
      sandboxRuntimeLabel: string | null,
      words: string,
      runtime: string | null,
      degradedSources: Array<string>,
    ) => {
      const data: ClosedLoopOverviewData = makeOverviewData({
        degradedSources,
      });

      render(
        <MemoryRouter>
          <ClosedLoopOverviewView
            data={{
              ...data,
              advancedSettings: {
                ...data.advancedSettings,
                sandboxMode,
                sandboxRuntimeLabel,
              },
            }}
            routes={TEST_ROUTES}
            onAdjustAutonomy={jest.fn()}
            onDecideApproval={jest.fn()}
          />
        </MemoryRouter>,
      );

      const moreSettings: HTMLElement = openMoreSettings();
      const pill: HTMLElement = within(moreSettings).getByTestId(
        "closed-loop-sandbox-pill",
      );

      expect(pill).toHaveTextContent(words);
      expect(pill.parentElement!).toHaveTextContent(
        new RegExp(`^${words}${runtime || ""}$`),
      );
      expect(screen.queryByTestId("closed-loop-degraded-notice") !== null).toBe(
        sandboxMode === null,
      );
    },
  );
});

describe("the overview's answer, read", () => {
  // An unread switch is unknown: true and false only when the server said so.
  test("the project's AI switch is what the server said, and unknown otherwise", () => {
    const data: ClosedLoopOverviewData = makeOverviewData();
    const readSwitch: (value: unknown) => boolean | null | undefined = (
      value: unknown,
    ): boolean | null | undefined => {
      const advancedSettings: Record<string, unknown> = {
        ...data.advancedSettings,
      };

      if (value === undefined) {
        delete advancedSettings["projectAiEnabled"];
      } else {
        advancedSettings["projectAiEnabled"] = value;
      }

      return parseClosedLoopOverviewData({ ...data, advancedSettings })
        ?.advancedSettings.projectAiEnabled;
    };

    expect(readSwitch(true)).toBe(true);
    expect(readSwitch(false)).toBe(false);
    expect(readSwitch(null)).toBeNull();
    expect(readSwitch(undefined)).toBeNull();
    expect(readSwitch("true")).toBeNull();
  });

  /*
   * The rule counts and the Runners' sandbox, as the server said them, and
   * unknown otherwise: never "0 rules" or Not configured for a value the
   * server could not read (#13507).
   */
  test("the rule counts and the sandbox are what the server said, and unknown otherwise", () => {
    const data: ClosedLoopOverviewData = makeOverviewData();
    const readSetting: (
      key: string,
      value: unknown,
    ) => ClosedLoopOverviewData["advancedSettings"] | undefined = (
      key: string,
      value: unknown,
    ): ClosedLoopOverviewData["advancedSettings"] | undefined => {
      const advancedSettings: Record<string, unknown> = {
        ...data.advancedSettings,
      };

      if (value === undefined) {
        delete advancedSettings[key];
      } else {
        advancedSettings[key] = value;
      }

      return parseClosedLoopOverviewData({ ...data, advancedSettings })
        ?.advancedSettings;
    };

    for (const key of [
      "activePolicyRuleCount",
      "autoRemediationRuleCount",
    ] as const) {
      expect(readSetting(key, 3)?.[key]).toBe(3);
      expect(readSetting(key, 0)?.[key]).toBe(0);
      expect(readSetting(key, null)?.[key]).toBeNull();
      expect(readSetting(key, undefined)?.[key]).toBeNull();
      expect(readSetting(key, "3")?.[key]).toBeNull();
      expect(readSetting(key, -1)?.[key]).toBeNull();
    }

    expect(readSetting("sandboxMode", "host")?.sandboxMode).toBe("host");
    expect(readSetting("sandboxMode", "unconfigured")?.sandboxMode).toBe(
      "unconfigured",
    );
    expect(readSetting("sandboxMode", "unknown")?.sandboxMode).toBe("unknown");
    expect(readSetting("sandboxMode", null)?.sandboxMode).toBeNull();
    expect(readSetting("sandboxMode", undefined)?.sandboxMode).toBeNull();
    expect(readSetting("sandboxMode", "docker")?.sandboxMode).toBeNull();

    expect(
      readSetting("sandboxRuntimeLabel", "gVisor")?.sandboxRuntimeLabel,
    ).toBe("gVisor");
    expect(
      readSetting("sandboxRuntimeLabel", null)?.sandboxRuntimeLabel,
    ).toBeNull();
    expect(
      readSetting("sandboxRuntimeLabel", undefined)?.sandboxRuntimeLabel,
    ).toBeNull();
  });
});

describe("a kind of fix, read", () => {
  const ANSWERS: Array<[string, JSONObject]> = [
    ["earned Level 3", makeLevel3Answer(false)],
    ["earned Level 3 and set to it", makeLevel3Answer(true)],
    ["at Level 2, on its way to Level 3", makeOnTheWayToLevel3Answer()],
  ];

  test.each(ANSWERS)(
    "%s: at Level 2, with no level above it",
    (_name: string, answer: JSONObject) => {
      expect(parseClosedLoopAutonomyLane(answer)).toMatchObject({
        earnedLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
        activeLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
        nextLevel: null,
        nextLevelSummary: null,
        canLoosen: false,
        canTighten: true,
      });
    },
  );

  test("below Level 2 it is what the server said", () => {
    const summary: string =
      "Need at least 10 decided pull requests for Level 2 (currently 4/10).";

    expect(
      parseClosedLoopAutonomyLane({
        ...makeLane(),
        earnedLevel: AutonomyTrustLevel.AutoPullRequest,
        activeLevel: AutonomyTrustLevel.Manual,
        nextLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
        nextLevelSummary: summary,
        canLoosen: true,
        canTighten: false,
      }),
    ).toMatchObject({
      earnedLevel: AutonomyTrustLevel.AutoPullRequest,
      activeLevel: AutonomyTrustLevel.Manual,
      nextLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      nextLevelSummary: summary,
      canLoosen: true,
      canTighten: false,
    });
  });

  test("it says at which level people hold it, also before it earned one", () => {
    const unearned: ClosedLoopAutonomyLaneSummary = makeLane({
      earnedLevel: AutonomyTrustLevel.Manual,
      activeLevel: AutonomyTrustLevel.Manual,
      nextLevel: AutonomyTrustLevel.AutoPullRequest,
    });

    for (const lane of [
      {
        heldLevel: AutonomyTrustLevel.Manual,
        canLoosen: true,
        canTighten: false,
      },
      { heldLevel: null, canLoosen: false, canTighten: true },
    ]) {
      expect(
        parseClosedLoopAutonomyLane({ ...unearned, ...lane }),
      ).toMatchObject(lane);
    }
  });

  test("a hold at Level 2, the highest there is, holds nothing back", () => {
    expect(
      parseClosedLoopAutonomyLane({
        ...makeLevel3Answer(false),
        heldLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      }),
    ).toMatchObject({
      activeLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      heldLevel: null,
      canLoosen: false,
      canTighten: true,
    });
  });

  test("a server that does not say what is held holds what is below its level", () => {
    const lane: Record<string, unknown> = {
      ...makeLane({
        activeLevel: AutonomyTrustLevel.AutoPullRequest,
        canLoosen: true,
      }),
    };
    delete lane["heldLevel"];

    expect(parseClosedLoopAutonomyLane(lane)).toMatchObject({
      heldLevel: AutonomyTrustLevel.AutoPullRequest,
      canLoosen: true,
    });
  });

  test("held at Level 1 after it earned Level 3, it can go up to Level 2", () => {
    expect(
      parseClosedLoopAutonomyLane({
        ...makeLevel3Answer(false),
        activeLevel: AutonomyTrustLevel.AutoPullRequest,
      }),
    ).toMatchObject({
      earnedLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      activeLevel: AutonomyTrustLevel.AutoPullRequest,
      canLoosen: true,
    });
  });
});

describe("ClosedLoopOverview page integration", () => {
  beforeEach(() => {
    goTo(`/dashboard/${PROJECT_ID}/ai/insights/autonomy`);
    Toast.dismissAll();

    jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue({});
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue({
      enableAi: true,
    } as unknown as Project);
  });

  afterEach(() => {
    cleanup();
    Toast.dismissAll();
    jest.restoreAllMocks();
  });

  test("loads overview, updates autonomy preference on click, and shows non-blocking toast", async () => {
    const initial: ClosedLoopOverviewData = makeOverviewData({
      pendingApprovals: [makePendingApproval()],
      pendingApprovalsTotalCount: 1,
    });
    const updatedResponse: ClosedLoopAutonomyAdjustmentResponse = {
      lane: makeLane({
        activeLevel: AutonomyTrustLevel.AutoPullRequest,
        heldLevel: AutonomyTrustLevel.AutoPullRequest,
        canLoosen: true,
        canTighten: true,
      }),
    };

    const apiPostSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockImplementation((async (args: {
        url: { toString: () => string };
      }): Promise<HTTPResponse<JSONObject>> => {
        const urlStr: string = args.url.toString();

        if (urlStr.endsWith(CLOSED_LOOP_OVERVIEW_SUMMARY_PATH)) {
          return new HTTPResponse<JSONObject>(
            200,
            initial as unknown as JSONObject,
            {},
          );
        }

        if (urlStr.endsWith(CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH)) {
          return new HTTPResponse<JSONObject>(
            200,
            updatedResponse as unknown as JSONObject,
            {},
          );
        }

        if (urlStr.endsWith("/unified-approval/decide")) {
          return new HTTPResponse<JSONObject>(200, { ok: true }, {});
        }

        return new HTTPResponse<JSONObject>(200, {}, {});
      }) as unknown as typeof API.post);

    render(
      <MemoryRouter>
        <ClosedLoopOverview
          pageRoute={RouteMap[PageMap.AI_INSIGHTS_CLOSED_LOOP] as Route}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    expect(screen.getByTestId("closed-loop-loading")).toBeInTheDocument();

    await waitFor(() => {
      expect(
        screen.getByTestId("closed-loop-overview-view"),
      ).toBeInTheDocument();
    });

    fireEvent.click(
      screen.getByTestId(
        `closed-loop-tighten-${CodeFixTaskType.ImproveLogging}`,
      ),
    );

    await waitFor(() => {
      expect(
        screen.getByTestId(
          `closed-loop-lane-level-${CodeFixTaskType.ImproveLogging}`,
        ),
      ).toHaveTextContent("Held at Level 1: Auto-PR");
    });

    expect(apiPostSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        data: {
          taskType: CodeFixTaskType.ImproveLogging,
          targetLevel: AutonomyTrustLevel.AutoPullRequest,
        },
      }),
    );
    expect(Toast.getToasts()[0]?.title).toBe(
      "Logging Hygiene updated to Level 1: Auto-PR",
    );

    // Approve pending item from strip.
    fireEvent.click(
      screen.getByTestId(
        `closed-loop-approve-${initial.pendingApprovals[0]!.id}`,
      ),
    );

    await waitFor(() => {
      expect(apiPostSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          data: expect.objectContaining({
            engine: UnifiedApprovalEngine.AutoRemediation,
            action: UnifiedApprovalDecisionAction.Approve,
          }),
        }),
      );
      expect(
        screen.getByTestId(
          `closed-loop-approve-${initial.pendingApprovals[0]!.id}`,
        ),
      ).not.toBeDisabled();
    });
  });

  test("letting go of a kind of fix says that nobody holds it any more", async () => {
    const held: ClosedLoopAutonomyLaneSummary = makeLane({
      earnedLevel: AutonomyTrustLevel.Manual,
      activeLevel: AutonomyTrustLevel.Manual,
      heldLevel: AutonomyTrustLevel.Manual,
      nextLevel: AutonomyTrustLevel.AutoPullRequest,
      canLoosen: true,
      canTighten: false,
    });
    const letGoOf: ClosedLoopAutonomyLaneSummary = {
      ...held,
      heldLevel: null,
      canLoosen: false,
      canTighten: true,
    };
    const apiPostSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockImplementation((async (args: {
        url: { toString: () => string };
      }): Promise<HTTPResponse<JSONObject>> => {
        const answer: unknown = args.url
          .toString()
          .endsWith(CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH)
          ? { lane: letGoOf }
          : makeOverviewData({ autonomyLanes: [held] });

        return new HTTPResponse<JSONObject>(200, answer as JSONObject, {});
      }) as unknown as typeof API.post);

    render(
      <MemoryRouter>
        <ClosedLoopOverview
          pageRoute={RouteMap[PageMap.AI_INSIGHTS_CLOSED_LOOP] as Route}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    fireEvent.click(
      await screen.findByTestId(`closed-loop-loosen-${held.taskType}`),
    );

    await waitFor(() => {
      expect(
        screen.getByTestId(`closed-loop-lane-level-${held.taskType}`)
          .textContent,
      ).toBe("Level 0: Manual");
    });
    expect(apiPostSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        data: {
          taskType: held.taskType,
          targetLevel: AutonomyTrustLevel.AutoPullRequest,
        },
      }),
    );
    expect(Toast.getToasts()[0]?.title).toBe(
      "Logging Hygiene is no longer held",
    );
  });

  test("a project AI switch the server could not read is shown as unknown, never as Enabled", async () => {
    const overview: ClosedLoopOverviewData = makeOverviewData({
      degradedSources: ["project-ai"],
    });

    jest.spyOn(API, "post").mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          ...overview,
          advancedSettings: {
            ...overview.advancedSettings,
            projectAiEnabled: null,
          },
        } as unknown as JSONObject,
        {},
      ),
    );

    render(
      <MemoryRouter>
        <ClosedLoopOverview
          pageRoute={RouteMap[PageMap.AI_INSIGHTS_CLOSED_LOOP] as Route}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("closed-loop-overview-view"),
      ).toBeInTheDocument();
    });

    const moreSettings: HTMLElement = screen.getByTestId(
      CLOSED_LOOP_MORE_SETTINGS_TEST_ID,
    );
    fireEvent.click(
      within(moreSettings).getByRole("button", { name: /More settings/i }),
    );

    expect(
      within(moreSettings).getByTestId("closed-loop-project-ai-pill"),
    ).toHaveTextContent("Unknown");
    expect(
      screen.getByTestId("closed-loop-degraded-notice"),
    ).toBeInTheDocument();
  });

  test("AI rules and Runners the server could not read are shown as unknown, never as no rules or Not configured", async () => {
    const overview: ClosedLoopOverviewData = makeOverviewData({
      degradedSources: ["auto-remediation-rules", "runners"],
    });

    jest.spyOn(API, "post").mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          ...overview,
          advancedSettings: {
            ...overview.advancedSettings,
            activePolicyRuleCount: null,
            autoRemediationRuleCount: null,
            sandboxMode: null,
            sandboxRuntimeLabel: null,
          },
        } as unknown as JSONObject,
        {},
      ),
    );

    render(
      <MemoryRouter>
        <ClosedLoopOverview
          pageRoute={RouteMap[PageMap.AI_INSIGHTS_CLOSED_LOOP] as Route}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("closed-loop-overview-view"),
      ).toBeInTheDocument();
    });

    const moreSettings: HTMLElement = screen.getByTestId(
      CLOSED_LOOP_MORE_SETTINGS_TEST_ID,
    );
    fireEvent.click(
      within(moreSettings).getByRole("button", { name: /More settings/i }),
    );

    expect(
      within(moreSettings).getByTestId("closed-loop-policy-rules"),
    ).toHaveTextContent(/^Unknown$/);
    expect(
      within(moreSettings).getByTestId("closed-loop-sandbox-pill"),
    ).toHaveTextContent(/^Unknown$/);
    expect(
      within(moreSettings).queryByText("Not configured"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("closed-loop-degraded-notice"),
    ).toBeInTheDocument();
  });

  test("renders ErrorMessage with retry when overview fetch fails", async () => {
    jest
      .spyOn(API, "post")
      .mockResolvedValue(
        new HTTPErrorResponse(
          500,
          { message: "Database temporarily unavailable." },
          {},
        ),
      );

    render(
      <MemoryRouter>
        <ClosedLoopOverview
          pageRoute={RouteMap[PageMap.AI_INSIGHTS_CLOSED_LOOP] as Route}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("closed-loop-error")).toBeInTheDocument();
    });

    expect(
      screen.getByText(/Database temporarily unavailable/i),
    ).toBeInTheDocument();
  });
});
