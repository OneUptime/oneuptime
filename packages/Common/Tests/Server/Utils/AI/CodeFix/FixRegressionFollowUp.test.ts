import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import ExceptionInstance from "../../../../../Models/AnalyticsModels/ExceptionInstance";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import DataSecurityIssuePullRequest from "../../../../../Models/DatabaseModels/DataSecurityIssuePullRequest";
import Project from "../../../../../Models/DatabaseModels/Project";
import TelemetryException from "../../../../../Models/DatabaseModels/TelemetryException";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import AIService from "../../../../../Server/Services/AIService";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import DataSecurityIssuePullRequestService from "../../../../../Server/Services/DataSecurityIssuePullRequestService";
import ExceptionInstanceService from "../../../../../Server/Services/ExceptionInstanceService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import TelemetryExceptionService from "../../../../../Server/Services/TelemetryExceptionService";
import FixProductionVerifier, {
  VerifierRun,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import FixRegressionFollowUp, {
  AutoFollowUpGateInput,
  AutomaticRound2Result,
  FOLLOW_UP_PULL_REQUEST_NOT_FOUND_MESSAGE,
  FixRegressionFollowUpOutcome,
  MAX_AUTOMATIC_ROUND2_ATTEMPTS_PER_FIX,
  ManualRound2Result,
  OnVerdictSettledResult,
  VerdictCommentResult,
  buildPostDeployTelemetrySummary,
  buildRound2ContextNotes,
  buildRound2FixPrompt,
  buildVerdictCommentMarker,
  composeProductionVerdictComment,
  evaluateAutoFollowUpGate,
  formatRedactedDiffSummary,
  hasProjectAutoFollowUpOptIn,
} from "../../../../../Server/Utils/AI/CodeFix/FixRegressionFollowUp";
import FixRunBudget from "../../../../../Server/Utils/AI/CodeFix/FixRunBudget";
import OpenPullRequestCap from "../../../../../Server/Utils/AI/CodeFix/OpenPullRequestCap";
import CodeTaskAccess, {
  CODE_TASK_ASK_REFUSED_MESSAGE,
} from "../../../../../Server/Utils/AI/CodeTask/CodeTaskAccess";
import CodeTaskGate from "../../../../../Server/Utils/AI/CodeTask/CodeTaskGate";
import CodeTaskRuns from "../../../../../Server/Utils/AI/CodeTask/CodeTaskRuns";
import {
  CodeHostComment,
  CodeHostPullRequestDetails,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostTypes";
import GitHubInstallationBinding from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import ProductionReviewHosts, {
  PolledReviewHost,
  ProductionReviewHost,
} from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewHost";
import DataSecurityLinkedFixLive from "../../../../../Server/Utils/DataSecurity/DataSecurityLinkedFixLive";
import logger from "../../../../../Server/Utils/Logger";
import AIRunStatus from "../../../../../Types/AI/AIRunStatus";
import {
  FixRegressionFollowUpTrigger,
  getFixRegressionFollowUpTaskContext,
} from "../../../../../Types/AI/CodeFixTaskContext";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import URL from "../../../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import {
  ProductionReviewPosting,
  ProductionReviewPullRequestContent,
} from "../../../../../Types/CodeRepository/ProductionReview";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../../Types/Date";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../../../Types/Exception/NotFoundException";
import ObjectID from "../../../../../Types/ObjectID";

const PROJECT_ID: ObjectID = new ObjectID(
  "b1111111-1111-4111-8111-111111111111",
);
const USER_ID: ObjectID = new ObjectID("b2222222-2222-4222-8222-222222222222");
const FIX_ID: ObjectID = new ObjectID("b3333333-3333-4333-8333-333333333333");
const RUN_ID: ObjectID = new ObjectID("b4444444-4444-4444-8444-444444444444");
const REPO_ID: ObjectID = new ObjectID("b5555555-5555-4555-8555-555555555555");
const ROUND2_RUN_ID: ObjectID = new ObjectID(
  "b6666666-6666-4666-8666-666666666666",
);
const EXCEPTION_ID: ObjectID = new ObjectID(
  "b7777777-7777-4777-8777-777777777777",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "b8888888-8888-4888-8888-888888888888",
);
const MERGE_SHA: string = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";
const NOW: Date = new Date("2026-12-07T16:00:00.000Z");
const DEPLOYED_AT: Date = new Date("2026-12-07T12:00:00.000Z");

const USER_PROPS: DatabaseCommonInteractionProps = {
  tenantId: PROJECT_ID,
  userId: USER_ID,
};

function makeRepository(
  overrides: Partial<CodeRepository> = {},
): CodeRepository {
  return {
    id: REPO_ID,
    _id: REPO_ID.toString(),
    projectId: PROJECT_ID,
    name: "checkout",
    organizationName: "acme",
    repositoryName: "checkout",
    mainBranchName: "main",
    repositoryHostedAt: CodeRepositoryType.GitHub,
    gitHubAppInstallationId: "4242",
    maxOpenFixPullRequests: 5,
    ...overrides,
  } as unknown as CodeRepository;
}

function makeFix(
  overrides: Partial<AIAgentTaskPullRequest> = {},
): AIAgentTaskPullRequest {
  return {
    id: FIX_ID,
    _id: FIX_ID.toString(),
    projectId: PROJECT_ID,
    aiRunId: RUN_ID,
    codeRepositoryId: REPO_ID,
    title: "Fix null pointer in checkout",
    pullRequestNumber: 88,
    pullRequestUrl: URL.fromString("https://github.com/acme/checkout/pull/88"),
    pullRequestState: PullRequestState.Merged,
    mergeCommitSha: MERGE_SHA,
    baseRefName: "main",
    headRefName: "oneuptime-fix-88",
    productionCheck: FixProductionCheck.Exception,
    productionStatus: FixProductionStatus.Regressed,
    productionSummary:
      "Exception happened 14 times in the 4 hours since version 3.1.0 shipped.",
    deployedAt: DEPLOYED_AT,
    deployedVersion: "3.1.0",
    deployedCommitSha: MERGE_SHA,
    codeRepository: makeRepository(),
    ...overrides,
  } as unknown as AIAgentTaskPullRequest;
}

function baseGateInput(
  overrides: Partial<AutoFollowUpGateInput> = {},
): AutoFollowUpGateInput {
  return {
    projectEnableAi: true,
    projectHasAutoFollowUpOptIn: true,
    pullRequestState: PullRequestState.Merged,
    productionStatus: FixProductionStatus.Regressed,
    originatingTaskType: CodeFixTaskType.FixException,
    isAlreadyFollowUpRun: false,
    priorAutomaticAttempts: 0,
    hasActiveFollowUpRun: false,
    hasRepository: true,
    maxOpenFixPullRequests: 5,
    openPullRequestCapAllowed: true,
    dailyBudgetAllowed: true,
    projectDailyAiLimitReached: false,
    ...overrides,
  };
}

function makeHostMock(
  overrides: Partial<ProductionReviewHost> = {},
): ProductionReviewHost {
  return {
    provider: CodeRepositoryType.GitHub,
    pullRequestTerm: "pull request",
    getPullRequest: jest
      .fn<() => Promise<CodeHostPullRequestDetails>>()
      .mockResolvedValue({
        number: 88,
        title: "Fix null pointer in checkout",
        isOpen: false,
        isMerged: true,
        isDraft: false,
        htmlUrl: "https://github.com/acme/checkout/pull/88",
        authorLogin: "oneuptime-bot",
        authorId: "1",
        headSha: MERGE_SHA,
        headRefName: "oneuptime-fix-88",
        baseRefName: "main",
        isFromFork: false,
        changedFilesCount: 1,
        changedLineCount: 4,
        updatedAt: NOW.toISOString(),
      }),
    listFiles: jest.fn<ProductionReviewHost["listFiles"]>().mockResolvedValue({
      files: [
        {
          filename: "src/checkout.ts",
          status: "modified",
          additions: 3,
          deletions: 1,
          patch:
            "@@ -10,1 +10,3 @@\n-return cart.total;\n+const token = 'sk-live-secret1234567890abcdef';\n+return cart?.total ?? 0;",
        },
      ],
      hasMore: false,
    }),
    isRepositoryPublic: jest
      .fn<() => Promise<boolean | null>>()
      .mockResolvedValue(false),
    writeComment: jest.fn<() => Promise<CodeHostComment>>().mockResolvedValue({
      commentId: 9001,
      htmlUrl: "https://github.com/acme/checkout/pull/88#issuecomment-9001",
    }),
    getReviewCommand: jest
      .fn<() => Promise<string | null>>()
      .mockResolvedValue(null),
    ...overrides,
  } as unknown as ProductionReviewHost;
}

describe("FixRegressionFollowUp pure helpers", () => {
  test("composeProductionVerdictComment renders Verified & Regressed on private repos and Link-only on public repos", () => {
    const verifiedPrivate: string = composeProductionVerdictComment({
      fixId: FIX_ID.toString(),
      status: FixProductionStatus.Verified,
      summary: "No occurrence in 24 hours since version 3.1.0 shipped.",
      deployedVersion: "3.1.0",
      taskUrl: "https://oneuptime.example/p/code/tasks/run-1",
      productName: "OneUptime",
      posting: ProductionReviewPosting.Review,
      isPublicRepository: false,
    });

    expect(verifiedPrivate).toContain(
      buildVerdictCommentMarker(
        FIX_ID.toString(),
        FixProductionStatus.Verified,
      ),
    );
    expect(verifiedPrivate).toContain("### OneUptime: Verified in production");
    expect(verifiedPrivate).toContain("`3.1.0`");
    expect(verifiedPrivate).toContain("No occurrence in 24 hours");
    expect(verifiedPrivate).not.toContain("Next steps");

    const regressedWithRound2: string = composeProductionVerdictComment({
      fixId: FIX_ID.toString(),
      status: FixProductionStatus.Regressed,
      summary:
        "Still failing for @everyone with token sk-live-secret1234567890abcdef",
      deployedVersion: "3.1.0",
      taskUrl: "https://oneuptime.example/p/code/tasks/run-1",
      round2TaskUrl: "https://oneuptime.example/p/code/tasks/run-2",
      productName: "OneUptime",
      posting: ProductionReviewPosting.Review,
      isPublicRepository: false,
      pullRequestTerm: "merge request",
    });

    expect(regressedWithRound2).toContain(
      "### OneUptime: Regressed in production",
    );
    expect(regressedWithRound2).toContain("View Round-2 fix task");
    expect(regressedWithRound2).toContain("Git revert merge request");
    expect(regressedWithRound2).not.toContain("@everyone");
    expect(regressedWithRound2).not.toContain("sk-live-secret1234567890abcdef");

    // Public repo Link-only: ZERO telemetry, ZERO verdict details, ZERO summary.
    const publicLink: string = composeProductionVerdictComment({
      fixId: FIX_ID.toString(),
      status: FixProductionStatus.Regressed,
      summary: "Sensitive service checkout-prod had 500 errors",
      deployedVersion: "3.1.0",
      taskUrl: "https://oneuptime.example/p/code/tasks/run-1",
      productName: "OneUptime",
      posting: ProductionReviewPosting.Link,
      isPublicRepository: true,
    });

    expect(publicLink).toContain("Production verification complete");
    expect(publicLink).toContain("View verdict in OneUptime");
    expect(publicLink).toContain(
      "Production telemetry is not posted on public repositories by default.",
    );
    expect(publicLink).not.toContain("Regressed");
    expect(publicLink).not.toContain("checkout-prod");
    expect(publicLink).not.toContain("3.1.0");
  });

  test("hasProjectAutoFollowUpOptIn requires enableAi !== false and lane-specific opt-in", () => {
    expect(hasProjectAutoFollowUpOptIn({}, FixProductionCheck.Exception)).toBe(
      false,
    );
    expect(
      hasProjectAutoFollowUpOptIn(
        { enableAi: false, enableAutomaticExceptionRemediation: true },
        FixProductionCheck.Exception,
      ),
    ).toBe(false);
    expect(
      hasProjectAutoFollowUpOptIn(
        { enableAi: true, enableAutomaticExceptionRemediation: true },
        FixProductionCheck.Exception,
      ),
    ).toBe(true);
    expect(
      hasProjectAutoFollowUpOptIn(
        { enableAi: true, enableAutomaticIncidentRemediation: true },
        FixProductionCheck.Recurrence,
      ),
    ).toBe(true);
    expect(
      hasProjectAutoFollowUpOptIn(
        { enableAi: true, enableAutomaticExceptionRemediation: true },
        FixProductionCheck.Recurrence,
      ),
    ).toBe(false);
    expect(
      hasProjectAutoFollowUpOptIn(
        { enableAi: true, enableAutomaticDataSecurityAi: true },
        FixProductionCheck.TelemetryLeak,
      ),
    ).toBe(true);
  });

  test("evaluateAutoFollowUpGate enforces every guardrail including max 1 automatic Round-2 and no Round-3 chains", () => {
    expect(evaluateAutoFollowUpGate(baseGateInput()).allowed).toBe(true);

    expect(
      evaluateAutoFollowUpGate(baseGateInput({ projectEnableAi: false }))
        .outcome,
    ).toBe(FixRegressionFollowUpOutcome.ProjectAiDisabled);

    expect(
      evaluateAutoFollowUpGate(
        baseGateInput({ projectHasAutoFollowUpOptIn: false }),
      ).outcome,
    ).toBe(FixRegressionFollowUpOutcome.NotOptedIn);

    expect(
      evaluateAutoFollowUpGate(
        baseGateInput({ pullRequestState: PullRequestState.Open }),
      ).outcome,
    ).toBe(FixRegressionFollowUpOutcome.NotMerged);

    expect(
      evaluateAutoFollowUpGate(
        baseGateInput({ productionStatus: FixProductionStatus.Verified }),
      ).outcome,
    ).toBe(FixRegressionFollowUpOutcome.NotRegressed);

    expect(
      evaluateAutoFollowUpGate(
        baseGateInput({
          originatingTaskType: CodeFixTaskType.WriteRegressionTest,
        }),
      ).outcome,
    ).toBe(FixRegressionFollowUpOutcome.UnsupportedTaskType);

    // Prevent Round-2 -> Round-3 infinite chain!
    expect(
      evaluateAutoFollowUpGate(baseGateInput({ isAlreadyFollowUpRun: true }))
        .outcome,
    ).toBe(FixRegressionFollowUpOutcome.AlreadyRound2Fix);

    // Hard cap: MAX_AUTOMATIC_ROUND2_ATTEMPTS_PER_FIX = 1.
    expect(MAX_AUTOMATIC_ROUND2_ATTEMPTS_PER_FIX).toBe(1);
    expect(
      evaluateAutoFollowUpGate(baseGateInput({ priorAutomaticAttempts: 1 }))
        .outcome,
    ).toBe(FixRegressionFollowUpOutcome.MaxAttemptsReached);

    expect(
      evaluateAutoFollowUpGate(baseGateInput({ hasActiveFollowUpRun: true }))
        .outcome,
    ).toBe(FixRegressionFollowUpOutcome.ActiveFollowUpExists);

    expect(
      evaluateAutoFollowUpGate(baseGateInput({ hasRepository: false })).outcome,
    ).toBe(FixRegressionFollowUpOutcome.NoRepository);

    expect(
      evaluateAutoFollowUpGate(baseGateInput({ maxOpenFixPullRequests: 0 }))
        .outcome,
    ).toBe(FixRegressionFollowUpOutcome.RepositoryDisabled);

    expect(
      evaluateAutoFollowUpGate(
        baseGateInput({ openPullRequestCapAllowed: false }),
      ).outcome,
    ).toBe(FixRegressionFollowUpOutcome.OpenPullRequestCapReached);

    expect(
      evaluateAutoFollowUpGate(baseGateInput({ dailyBudgetAllowed: false }))
        .outcome,
    ).toBe(FixRegressionFollowUpOutcome.DailyBudgetExceeded);

    expect(
      evaluateAutoFollowUpGate(
        baseGateInput({ projectDailyAiLimitReached: true }),
      ).outcome,
    ).toBe(FixRegressionFollowUpOutcome.DailyBudgetExceeded);
  });

  test("formatRedactedDiffSummary redacts secrets and ANSI codes before bounding", () => {
    const diff: string = formatRedactedDiffSummary({
      files: [
        {
          filename: "src/auth.ts",
          status: "modified",
          additions: 2,
          deletions: 1,
          patch:
            "\u001b[31m+const key = 'glpat-abcdefghijklmnop';\u001b[0m\n+const stripe = 'sk-live-1234567890abcdefghij';",
        },
      ],
      maxCharsPerFile: 200,
      maxTotalChars: 500,
    });

    expect(diff).toContain("File: src/auth.ts [modified] (+2/-1)");
    expect(diff).not.toContain("glpat-abcdefghijklmnop");
    expect(diff).not.toContain("sk-live-1234567890abcdefghij");
    expect(diff).not.toContain("\u001b[");

    const fallback: string = formatRedactedDiffSummary({
      files: [],
      mergeCommitSha: MERGE_SHA,
    });

    expect(fallback).toContain(`git show ${MERGE_SHA}`);
  });

  test("buildPostDeployTelemetrySummary includes redacted stack traces and respects omitPrivateDetails", () => {
    const withTraces: string = buildPostDeployTelemetrySummary({
      productionCheck: FixProductionCheck.Exception,
      productionSummary: "Exception recurred 12 times",
      deployedVersion: "3.1.0",
      deployedCommitSha: MERGE_SHA,
      deployedAt: DEPLOYED_AT,
      postDeployExceptions: [
        {
          exceptionType: "TypeError",
          message:
            "Cannot read total with Authorization: Bearer secret-jwt-token-xyz12345",
          stackTrace: "TypeError: boom\n    at checkout (src/checkout.ts:14:9)",
          release: "3.1.0",
          time: NOW,
        },
      ],
    });

    expect(withTraces).toContain("TypeError");
    expect(withTraces).toContain("src/checkout.ts:14:9");
    expect(withTraces).not.toContain("secret-jwt-token-xyz12345");

    const omitted: string = buildPostDeployTelemetrySummary({
      productionCheck: FixProductionCheck.Exception,
      productionSummary: "Exception recurred 12 times",
      postDeployExceptions: [
        {
          exceptionType: "TypeError",
          message: "private detail",
          stackTrace: "at secretFrame",
        },
      ],
      omitPrivateDetails: true,
    });

    expect(omitted).not.toContain("private detail");
    expect(omitted).not.toContain("secretFrame");
  });

  test("buildRound2FixPrompt and buildRound2ContextNotes apply untrusted-data framing", () => {
    const prompt: string = buildRound2FixPrompt({
      pullRequestNumber: 88,
      originalTitle: "Fix null check",
      mergeCommitSha: MERGE_SHA,
      productionCheck: FixProductionCheck.Exception,
      regressionSummary: "Still failing after 3.1.0",
    });

    expect(prompt).toContain("Round-2 fix: pull request #88");
    expect(prompt).toContain("diagnostic data only");
    expect(prompt).toContain("Do not repeat the failed approach");

    const notes: ReturnType<typeof buildRound2ContextNotes> =
      buildRound2ContextNotes({
        previousDiffSummary: "+return 0;",
        postDeployTelemetrySummary: "TypeError at line 14",
      });

    expect(notes).toHaveLength(2);
    expect(notes[0]!.text).toContain(
      "--- BEGIN PREVIOUS PR DIFF (DIAGNOSTIC DATA ONLY) ---",
    );
    expect(notes[1]!.text).toContain(
      "--- BEGIN POST-DEPLOY TELEMETRY (DIAGNOSTIC DATA ONLY) ---",
    );
  });
});

describe("FixRegressionFollowUp PR verdict comments (GitHub / GitLab / Forgejo)", () => {
  let hostMock: ProductionReviewHost;
  let updates: Array<Record<string, unknown>>;

  beforeEach(() => {
    hostMock = makeHostMock();
    updates = [];

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(GlobalCache, "setStringIfNotExists").mockResolvedValue(true);
    jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined);
    jest
      .spyOn(GitHubInstallationBinding, "isInstallationBoundToProject")
      .mockResolvedValue(true);
    jest.spyOn(ProductionReviewHosts, "gitHub").mockReturnValue(hostMock);
    jest
      .spyOn(ProductionReviewHosts, "openPolled")
      .mockResolvedValue(hostMock as unknown as PolledReviewHost);
    jest.spyOn(AIRunService, "findOneBy").mockResolvedValue({
      id: RUN_ID,
      projectId: PROJECT_ID,
    } as unknown as AIRun);
    jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockImplementation((async (data: unknown) => {
        updates.push(data as Record<string, unknown>);
        return {} as never;
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("posts Verified comment on GitHub private repo and persists verdictComment evidence", async () => {
    const fix: AIAgentTaskPullRequest = makeFix({
      productionStatus: FixProductionStatus.Verified,
    });

    const result: VerdictCommentResult =
      await FixRegressionFollowUp.postProductionVerdictComment({
        fix,
        verdict: {
          status: FixProductionStatus.Verified,
          summary: "No occurrences for 24h after version 3.1.0 shipped.",
        },
        now: NOW,
      });

    expect(result).toEqual({
      posted: true,
      commentId: 9001,
      commentUrl: "https://github.com/acme/checkout/pull/88#issuecomment-9001",
      posting: "Review",
    });
    expect(hostMock.writeComment).toHaveBeenCalledWith(
      expect.objectContaining({
        pullRequest: expect.objectContaining({ number: 88 }),
        commentId: undefined,
        body: expect.stringContaining("Verified in production"),
      }),
    );
    expect(updates).toHaveLength(1);
    expect(fix.productionBaseline?.verdictComment).toEqual(
      expect.objectContaining({
        status: FixProductionStatus.Verified,
        commentId: 9001,
        posting: "Review",
      }),
    );
  });

  test("posts link-only comment on public or unknown-visibility repositories (fail closed)", async () => {
    (hostMock.isRepositoryPublic as jest.Mock).mockResolvedValue(null);

    const fix: AIAgentTaskPullRequest = makeFix();
    const result: VerdictCommentResult =
      await FixRegressionFollowUp.postProductionVerdictComment({
        fix,
        verdict: {
          status: FixProductionStatus.Regressed,
          summary: "Internal error details that must stay private",
        },
        now: NOW,
      });

    expect(result.posted).toBe(true);
    expect(result.posting).toBe("Link");

    const writtenBody: string = (
      (hostMock.writeComment as jest.Mock).mock.calls[0]![0] as {
        body: string;
      }
    ).body;

    expect(writtenBody).toContain("Production verification complete");
    expect(writtenBody).not.toContain("Internal error details");
    expect(writtenBody).not.toContain("Regressed");

    // ReviewEvenIfPublic overrides public repo link-only when explicitly opted in.
    (hostMock.isRepositoryPublic as jest.Mock).mockResolvedValue(true);
    const optedInFix: AIAgentTaskPullRequest = makeFix({
      codeRepository: makeRepository({
        productionReviewPullRequestContent:
          ProductionReviewPullRequestContent.ReviewEvenIfPublic,
      }),
    });
    const optedInResult: VerdictCommentResult =
      await FixRegressionFollowUp.postProductionVerdictComment({
        fix: optedInFix,
        verdict: {
          status: FixProductionStatus.Regressed,
          summary: "Aggregate regression count: 14",
        },
        now: NOW,
      });

    expect(optedInResult.posting).toBe("Review");
  });

  test("posts comments on GitLab and Forgejo via ProductionReviewHosts.openPolled", async () => {
    const gitLabHost: ProductionReviewHost = makeHostMock({
      provider: CodeRepositoryType.GitLab,
      pullRequestTerm: "merge request",
    });
    jest
      .spyOn(ProductionReviewHosts, "openPolled")
      .mockResolvedValueOnce(gitLabHost as unknown as PolledReviewHost);

    const gitLabFix: AIAgentTaskPullRequest = makeFix({
      codeRepository: makeRepository({
        repositoryHostedAt: CodeRepositoryType.GitLab,
        gitLabProjectId: "99",
      }),
    });

    const gitLabRes: VerdictCommentResult =
      await FixRegressionFollowUp.postProductionVerdictComment({
        fix: gitLabFix,
        verdict: {
          status: FixProductionStatus.Regressed,
          summary: "Still failing after deploy",
        },
        now: NOW,
      });

    expect(gitLabRes.posted).toBe(true);
    expect(
      (
        (gitLabHost.writeComment as jest.Mock).mock.calls[0]![0] as {
          body: string;
        }
      ).body,
    ).toContain("merge request");

    const forgejoHost: ProductionReviewHost = makeHostMock({
      provider: CodeRepositoryType.Forgejo,
      pullRequestTerm: "pull request",
    });
    jest
      .spyOn(ProductionReviewHosts, "openPolled")
      .mockResolvedValueOnce(forgejoHost as unknown as PolledReviewHost);

    const forgejoFix: AIAgentTaskPullRequest = makeFix({
      codeRepository: makeRepository({
        repositoryHostedAt: CodeRepositoryType.Forgejo,
      }),
    });

    const forgejoRes: VerdictCommentResult =
      await FixRegressionFollowUp.postProductionVerdictComment({
        fix: forgejoFix,
        verdict: {
          status: FixProductionStatus.Verified,
          summary: "Fixed in production",
        },
        now: NOW,
      });

    expect(forgejoRes.posted).toBe(true);
  });

  test("dedupes same-status comments, edits in place on Verified -> Regressed, and refuses unbound GitHub installation", async () => {
    // Already posted for Regressed -> skipped.
    const alreadyPosted: AIAgentTaskPullRequest = makeFix({
      productionBaseline: {
        verdictComment: {
          status: FixProductionStatus.Regressed,
          commentId: 9001,
          posting: "Review",
          postedAt: NOW.toISOString(),
        },
      },
    });

    const dupResult: VerdictCommentResult =
      await FixRegressionFollowUp.postProductionVerdictComment({
        fix: alreadyPosted,
        verdict: {
          status: FixProductionStatus.Regressed,
          summary: "Still regressed",
        },
        now: NOW,
      });

    expect(dupResult.posted).toBe(false);
    expect(hostMock.writeComment).not.toHaveBeenCalled();

    // Earlier Verified comment -> transitions to Regressed -> edits commentId in place!
    const transitioned: AIAgentTaskPullRequest = makeFix({
      productionBaseline: {
        verdictComment: {
          status: FixProductionStatus.Verified,
          commentId: 7777,
          posting: "Review",
          postedAt: NOW.toISOString(),
        },
      },
    });

    const editResult: VerdictCommentResult =
      await FixRegressionFollowUp.postProductionVerdictComment({
        fix: transitioned,
        verdict: {
          status: FixProductionStatus.Regressed,
          summary: "Leak came back",
        },
        now: NOW,
      });

    expect(editResult.posted).toBe(true);
    expect(hostMock.writeComment).toHaveBeenCalledWith(
      expect.objectContaining({ commentId: 7777 }),
    );

    // Cross-tenant GitHub installation not bound to project -> refused!
    jest
      .spyOn(GitHubInstallationBinding, "isInstallationBoundToProject")
      .mockResolvedValueOnce(false);
    (hostMock.writeComment as jest.Mock).mockClear();

    const unboundResult: VerdictCommentResult =
      await FixRegressionFollowUp.postProductionVerdictComment({
        fix: makeFix(),
        verdict: {
          status: FixProductionStatus.Verified,
          summary: "Verified",
        },
        now: NOW,
      });

    expect(unboundResult.posted).toBe(false);
    expect(hostMock.writeComment).not.toHaveBeenCalled();
  });

  test("never throws on host errors and releases Valkey dedupe key", async () => {
    (hostMock.writeComment as jest.Mock).mockRejectedValueOnce(
      new Error("GitHub 502 Bad Gateway"),
    );

    const result: VerdictCommentResult =
      await FixRegressionFollowUp.postProductionVerdictComment({
        fix: makeFix(),
        verdict: {
          status: FixProductionStatus.Regressed,
          summary: "Regressed",
        },
        now: NOW,
      });

    expect(result.posted).toBe(false);
    expect(GlobalCache.deleteKey).toHaveBeenCalledTimes(1);
    expect(updates).toHaveLength(0);
  });

  test("omits telemetry summary on PR comment when originating AIRun carries a private incident", async () => {
    jest.spyOn(AIRunService, "findOneBy").mockResolvedValueOnce({
      id: RUN_ID,
      projectId: PROJECT_ID,
      triggeredByIncidentId: INCIDENT_ID,
    } as unknown as AIRun);

    const result: VerdictCommentResult =
      await FixRegressionFollowUp.postProductionVerdictComment({
        fix: makeFix(),
        verdict: {
          status: FixProductionStatus.Regressed,
          summary: "Monitor raised incident INC-99 again",
        },
        now: NOW,
      });

    expect(result.posted).toBe(true);
    const writtenBody: string = (
      (hostMock.writeComment as jest.Mock).mock.calls[0]![0] as {
        body: string;
      }
    ).body;

    expect(writtenBody).not.toContain("INC-99");
  });
});

describe("FixRegressionFollowUp automatic & manual Round-2 triggers and Verifier integration", () => {
  let hostMock: ProductionReviewHost;
  let startAutoSpy: SpyInstance<typeof CodeTaskRuns.startForRegressionFollowUp>;
  let startManualSpy: SpyInstance<typeof CodeTaskRuns.start>;
  let updates: Array<Record<string, unknown>>;

  beforeEach(() => {
    hostMock = makeHostMock();
    updates = [];

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(GlobalCache, "setStringIfNotExists").mockResolvedValue(true);
    jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined);
    jest
      .spyOn(GitHubInstallationBinding, "isInstallationBoundToProject")
      .mockResolvedValue(true);
    jest.spyOn(ProductionReviewHosts, "gitHub").mockReturnValue(hostMock);

    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      enableAi: true,
      enableAutomaticExceptionRemediation: true,
    } as unknown as Project);

    jest.spyOn(AIRunService, "findOneBy").mockResolvedValue({
      id: RUN_ID,
      _id: RUN_ID.toString(),
      projectId: PROJECT_ID,
      codeFixTaskType: CodeFixTaskType.FixException,
      triggeredByTelemetryExceptionId: EXCEPTION_ID,
    } as unknown as AIRun);
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);

    jest.spyOn(TelemetryExceptionService, "findOneBy").mockResolvedValue({
      id: EXCEPTION_ID,
      _id: EXCEPTION_ID.toString(),
      projectId: PROJECT_ID,
      fingerprint: "fp-checkout-null",
    } as unknown as TelemetryException);
    jest
      .spyOn(TelemetryExceptionService, "getGroupFingerprintsOf")
      .mockResolvedValue(["fp-checkout-null"]);
    jest.spyOn(ExceptionInstanceService, "findBy").mockResolvedValue([
      {
        exceptionType: "TypeError",
        message: "Cannot read properties of undefined (reading 'total')",
        stackTrace: "TypeError: boom\n  at calcTotal (src/checkout.ts:12:5)",
        release: "3.1.0",
        time: NOW,
      } as unknown as ExceptionInstance,
    ]);

    jest.spyOn(FixRunBudget, "getBudgetStatus").mockResolvedValue({
      allowed: true,
      runsToday: 1,
      limit: 20,
      paused: false,
    });
    jest
      .spyOn(AIService, "getReachedProjectDailyLimit")
      .mockResolvedValue(null);
    jest.spyOn(OpenPullRequestCap, "checkForRepository").mockResolvedValue({
      allowed: true,
      openCount: 0,
      limit: 5,
      paused: false,
    });
    jest.spyOn(CodeTaskGate, "getBlocker").mockResolvedValue(null);
    jest.spyOn(CodeTaskGate, "assertCanStart").mockResolvedValue(undefined);
    jest
      .spyOn(CodeTaskAccess, "getReadableRepository")
      .mockResolvedValue(makeRepository());
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);
    jest
      .spyOn(CodeRepositoryService, "findOneBy")
      .mockResolvedValue(makeRepository());

    jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockImplementation((async (data: unknown) => {
        updates.push(data as Record<string, unknown>);
        return {} as never;
      }) as never);

    startAutoSpy = jest
      .spyOn(CodeTaskRuns, "startForRegressionFollowUp")
      .mockResolvedValue({
        id: ROUND2_RUN_ID,
        _id: ROUND2_RUN_ID.toString(),
      } as unknown as AIRun);

    startManualSpy = jest.spyOn(CodeTaskRuns, "start").mockResolvedValue({
      id: ROUND2_RUN_ID,
      _id: ROUND2_RUN_ID.toString(),
    } as unknown as AIRun);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("onVerdictSettled queues automatic Round-2 with redacted diff + post-deploy stack trace and posts PR comment linking it", async () => {
    const fix: AIAgentTaskPullRequest = makeFix();

    const result: OnVerdictSettledResult =
      await FixRegressionFollowUp.onVerdictSettled({
        fix,
        verdict: {
          status: FixProductionStatus.Regressed,
          summary:
            "Exception happened 14 times in the 4 hours since version 3.1.0 shipped.",
        },
        deploy: {
          deployedAt: DEPLOYED_AT,
          deployedVersion: "3.1.0",
          deployedCommitSha: MERGE_SHA,
        },
        now: NOW,
      });

    expect(result.followUp?.enqueued).toBe(true);
    expect(result.followUp?.aiRunId?.toString()).toBe(ROUND2_RUN_ID.toString());
    expect(result.comment.posted).toBe(true);

    // Verify Round-2 payload carries redacted diff + post-deploy stack trace + taskContext!
    const callArg: Record<string, unknown> = startAutoSpy.mock
      .calls[0]![0] as Record<string, unknown>;
    const ctx: Array<{ label?: string; text?: string }> = callArg[
      "context"
    ] as Array<{ label?: string; text?: string }>;

    expect(ctx).toHaveLength(2);
    expect(ctx[0]!.text).toContain("src/checkout.ts");
    expect(ctx[0]!.text).not.toContain("sk-live-secret1234567890abcdef");
    expect(ctx[1]!.text).toContain("calcTotal (src/checkout.ts:12:5)");
    expect(callArg["triggeredByTelemetryExceptionId"]).toEqual(EXCEPTION_ID);

    const followUpCtx: ReturnType<typeof getFixRegressionFollowUpTaskContext> =
      getFixRegressionFollowUpTaskContext({
        regressionFollowUp: callArg["regressionFollowUp"] as never,
      });

    expect(followUpCtx).toEqual(
      expect.objectContaining({
        originalPullRequestId: FIX_ID.toString(),
        roundNumber: 2,
        trigger: FixRegressionFollowUpTrigger.Automatic,
        productionCheck: FixProductionCheck.Exception,
      }),
    );

    // PR comment mentions the auto-queued Round-2 fix!
    const writtenBody: string = (
      (hostMock.writeComment as jest.Mock).mock.calls[0]![0] as {
        body: string;
      }
    ).body;

    expect(writtenBody).toContain("View Round-2 fix task");
    expect(writtenBody).toContain(ROUND2_RUN_ID.toString());
  });

  test("caps automatic Round-2 at 1 per original fix and never chains Round-2 into Round-3", async () => {
    // 1. Original fix already had 1 automatic Round-2 in productionBaseline.
    const fixWithPrior: AIAgentTaskPullRequest = makeFix({
      productionBaseline: {
        round2FollowUp: {
          aiRunId: ROUND2_RUN_ID.toString(),
          trigger: "automatic",
          queuedAt: DEPLOYED_AT.toISOString(),
        },
      },
    });
    jest.spyOn(AIRunService, "findOneBy").mockImplementation((async (args: {
      query: { _id: string };
    }) => {
      if (args.query._id === ROUND2_RUN_ID.toString()) {
        return {
          id: ROUND2_RUN_ID,
          status: AIRunStatus.Error,
        };
      }
      return {
        id: RUN_ID,
        projectId: PROJECT_ID,
        codeFixTaskType: CodeFixTaskType.FixException,
      };
    }) as never);

    const capped: AutomaticRound2Result =
      await FixRegressionFollowUp.triggerAutomaticRound2Fix({
        fix: fixWithPrior,
        verdict: {
          status: FixProductionStatus.Regressed,
          summary: "Regressed",
        },
        now: NOW,
      });

    expect(capped.enqueued).toBe(false);
    expect(capped.outcome).toBe(
      FixRegressionFollowUpOutcome.MaxAttemptsReached,
    );
    expect(startAutoSpy).not.toHaveBeenCalled();

    // 2. A PR that WAS ITSELF a Round-2 fix regresses -> never queues Round-3!
    jest.spyOn(AIRunService, "findOneBy").mockResolvedValueOnce({
      id: RUN_ID,
      projectId: PROJECT_ID,
      codeFixTaskType: CodeFixTaskType.CodeRequest,
      taskContext: {
        regressionFollowUp: {
          originalPullRequestId: ObjectID.generate().toString(),
          roundNumber: 2,
          trigger: FixRegressionFollowUpTrigger.Automatic,
          regressionSummary: "Round 1 failed",
        },
      },
    } as unknown as AIRun);

    const noRound3: AutomaticRound2Result =
      await FixRegressionFollowUp.triggerAutomaticRound2Fix({
        fix: makeFix(),
        verdict: {
          status: FixProductionStatus.Regressed,
          summary: "Round 2 regressed too",
        },
        now: NOW,
      });

    expect(noRound3.enqueued).toBe(false);
    expect(noRound3.outcome).toBe(
      FixRegressionFollowUpOutcome.AlreadyRound2Fix,
    );
    expect(startAutoSpy).not.toHaveBeenCalled();
  });

  test("skips automatic Round-2 when project did not opt in", async () => {
    jest.spyOn(ProjectService, "findOneById").mockResolvedValueOnce({
      id: PROJECT_ID,
      enableAi: true,
      enableAutomaticExceptionRemediation: false,
      enableInsightFixTasks: false,
    } as unknown as Project);

    const res: AutomaticRound2Result =
      await FixRegressionFollowUp.triggerAutomaticRound2Fix({
        fix: makeFix(),
        verdict: {
          status: FixProductionStatus.Regressed,
          summary: "Regressed",
        },
        now: NOW,
      });

    expect(res.enqueued).toBe(false);
    expect(res.outcome).toBe(FixRegressionFollowUpOutcome.NotOptedIn);
    expect(startAutoSpy).not.toHaveBeenCalled();
  });

  test("triggerManualRound2Fix enforces privacy boundaries, propagates carried records, and dedupes", async () => {
    // Unreadable private PR -> 404 before touching repo or queuing run.
    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneBy")
      .mockResolvedValueOnce(null);

    await expect(
      FixRegressionFollowUp.triggerManualRound2Fix({
        projectId: PROJECT_ID,
        pullRequestId: FIX_ID,
        userId: USER_ID,
        props: USER_PROPS,
      }),
    ).rejects.toThrow(
      new NotFoundException(FOLLOW_UP_PULL_REQUEST_NOT_FOUND_MESSAGE),
    );
    expect(startManualSpy).not.toHaveBeenCalled();

    // Viewer without repo edit permission -> 422 NotAuthorizedException.
    const carriedFix: AIAgentTaskPullRequest = makeFix({
      carriedIncidentIds: [INCIDENT_ID.toString()],
    });
    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneBy")
      .mockResolvedValue(carriedFix);
    jest
      .spyOn(CodeTaskAccess, "canAskInRepository")
      .mockResolvedValueOnce(false);

    await expect(
      FixRegressionFollowUp.triggerManualRound2Fix({
        projectId: PROJECT_ID,
        pullRequestId: FIX_ID,
        userId: USER_ID,
        props: USER_PROPS,
      }),
    ).rejects.toThrow(
      new NotAuthorizedException(CODE_TASK_ASK_REFUSED_MESSAGE),
    );

    // Authorized caller -> queues Round-2 preserving carriedIncidentIds!
    const created: ManualRound2Result =
      await FixRegressionFollowUp.triggerManualRound2Fix({
        projectId: PROJECT_ID,
        pullRequestId: FIX_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    expect(created).toEqual({
      aiRunId: ROUND2_RUN_ID,
      alreadyExisted: false,
    });
    const manualArg: Record<string, unknown> = startManualSpy.mock
      .calls[0]![0] as Record<string, unknown>;

    expect(manualArg["carries"]).toEqual({
      incidentIds: [INCIDENT_ID.toString()],
      alertIds: [],
    });

    // Second click while Round-2 is running -> idempotent dedupe!
    jest.spyOn(AIRunService, "findOneBy").mockResolvedValueOnce({
      id: ROUND2_RUN_ID,
      status: AIRunStatus.Running,
    } as unknown as AIRun);

    const dup: ManualRound2Result =
      await FixRegressionFollowUp.triggerManualRound2Fix({
        projectId: PROJECT_ID,
        pullRequestId: FIX_ID,
        userId: USER_ID,
        props: USER_PROPS,
      });

    expect(dup).toEqual({
      aiRunId: ROUND2_RUN_ID,
      alreadyExisted: true,
    });
    expect(startManualSpy).toHaveBeenCalledTimes(1);
  });

  test("FixProductionVerifier.settle triggers onVerdictSettled only on terminal Verified/Regressed AI PR transitions", async () => {
    const onSettledSpy: SpyInstance<
      typeof FixRegressionFollowUp.onVerdictSettled
    > = jest
      .spyOn(FixRegressionFollowUp, "onVerdictSettled")
      .mockResolvedValue({ comment: { posted: true } });

    const verifierRun: VerifierRun = {
      now: NOW,
      tokens: new Map<string, string | null>(),
      failedCompares: new Set<string>(),
    };

    // Watching -> does NOT call onVerdictSettled.
    const watchingFix: AIAgentTaskPullRequest = makeFix({
      productionStatus: FixProductionStatus.AwaitingDeploy,
    });

    await FixProductionVerifier.settle(watchingFix, verifierRun, {
      status: FixProductionStatus.Watching,
      summary: "Deployed, watching.",
    });
    expect(onSettledSpy).not.toHaveBeenCalled();

    // Watching -> Regressed -> calls onVerdictSettled once!
    await FixProductionVerifier.settle(watchingFix, verifierRun, {
      status: FixProductionStatus.Regressed,
      summary: "Still failing.",
    });
    expect(onSettledSpy).toHaveBeenCalledTimes(1);

    // Same status Regressed again -> does NOT re-trigger!
    await FixProductionVerifier.settle(watchingFix, verifierRun, {
      status: FixProductionStatus.Regressed,
      summary: "Updated wording.",
    });
    expect(onSettledSpy).toHaveBeenCalledTimes(1);

    // Linked Data Security PR (person's own PR, not AI fix) -> never triggers!
    jest
      .spyOn(
        DataSecurityIssuePullRequestService,
        "updateColumnsByIdWithoutHooks",
      )
      .mockResolvedValue(undefined);
    jest
      .spyOn(DataSecurityLinkedFixLive, "noteProductionWrite")
      .mockImplementation(() => {
        return undefined;
      });
    const linkedFix: DataSecurityIssuePullRequest = {
      id: ObjectID.generate(),
      projectId: PROJECT_ID,
      dataSecurityIssueId: ObjectID.generate(),
      productionStatus: FixProductionStatus.Watching,
    } as unknown as DataSecurityIssuePullRequest;

    await FixProductionVerifier.settle(linkedFix, verifierRun, {
      status: FixProductionStatus.Regressed,
      summary: "Still written.",
    });
    expect(onSettledSpy).toHaveBeenCalledTimes(1);
  });
});
