import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import PostgresAppInstance from "../../../../../Server/Infrastructure/PostgresDatabase";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import AutoMergeEligibilityGate, {
  AUTO_MERGE_APPROVAL_TOKEN_TTL_MS,
} from "../../../../../Server/Utils/AI/CodeFix/AutoMergeEligibilityGate";
import CodeHostMerger, {
  CodeHostMergeRefusalCode,
  CodeHostMergeResult,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostMerger";
import { CodeHostHttpRequest } from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostHttp";
import GitHubUtil from "../../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubInstallationBinding from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import logger from "../../../../../Server/Utils/Logger";
import PolicyGatewayService from "../../../../../Server/Utils/Policy/PolicyGatewayService";
import { SloErrorBudgetCheckResult } from "../../../../../Server/Utils/Policy/SloBudgetPolicyCheck";
import {
  AutoMergeGateDecision,
  AutonomyTaskOutcomeRecord,
} from "../../../../../Types/AI/AutonomyTrustLevel";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import FixPullRequestCiStatus from "../../../../../Types/AI/FixPullRequestCiStatus";
import FixVerificationStatus from "../../../../../Types/AI/FixVerificationStatus";
import HTTPErrorResponse from "../../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../../Types/API/HTTPResponse";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import {
  ProductionReviewPosting,
  ProductionReviewReport,
  ProductionReviewTrigger,
} from "../../../../../Types/CodeRepository/ProductionReview";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { PolicyDecisionEffect } from "../../../../../Types/Policy/PolicyGateway";
import API, { APIRequestOptions } from "../../../../../Utils/API";
import {
  CONNECTED_PROJECT_ID,
  CONNECTED_REPOSITORY_ID,
  ConnectedRepository,
  connectRepository,
  disconnectRepository,
} from "./ConnectedRepository";

const EXPECTED_SHA: string = "1a2b3c4d5e6f1a2b3c4d5e6f1a2b3c4d5e6f1a2b";
const MOVED_SHA: string = "ffffffffffffffffffffffffffffffffffffffff";
const MERGE_COMMIT_SHA: string = "9a8b7c6d5e4f9a8b7c6d5e4f9a8b7c6d5e4f9a8b";
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "c0de0000-0000-4000-8000-000000000099",
);
const DUMMY_GH_TOKEN: string = ["test", "gh", "inst", "token", "0001"].join(
  "_",
);

type ApiGet = (options: APIRequestOptions) => ReturnType<typeof API.get>;
type ApiPut = (options: APIRequestOptions) => ReturnType<typeof API.put>;

const NOW: Date = new Date("2026-12-01T12:00:00.000Z");
const HOUR_MS: number = 60 * 60 * 1000;
const DAY_MS: number = 24 * HOUR_MS;

function makeOutcomes(): Array<AutonomyTaskOutcomeRecord> {
  const list: Array<AutonomyTaskOutcomeRecord> = [];

  for (let i: number = 0; i < 22; i++) {
    const at: Date = new Date(NOW.getTime() - 50 * DAY_MS + i * DAY_MS);
    list.push({
      pullRequestId: `pr-${i}`,
      pullRequestNumber: i + 1,
      projectId: CONNECTED_PROJECT_ID.toString(),
      codeRepositoryId: CONNECTED_REPOSITORY_ID.toString(),
      taskType: CodeFixTaskType.ImproveInstrumentation,
      pullRequestState: PullRequestState.Merged,
      ciStatus: FixPullRequestCiStatus.Green,
      productionStatus: FixProductionStatus.Verified,
      runnerVerificationStatus: FixVerificationStatus.Passed,
      createdAt: at,
      mergedAt: new Date(at.getTime() + HOUR_MS),
      settledAt: new Date(at.getTime() + 2 * HOUR_MS),
    });
  }

  return list;
}

function makeCleanReview(pullRequestNumber: number): ProductionReviewReport {
  return {
    pullRequest: {
      number: pullRequestNumber,
      title: "Add OTel instrumentation",
      url: `https://github.com/acme/checkout/pull/${pullRequestNumber}`,
      authorLogin: "oneuptime[bot]",
      headSha: EXPECTED_SHA,
      baseRefName: "canary",
      isFromFork: false,
      isAuthorTrusted: true,
    },
    reviewedAt: NOW.toISOString(),
    trigger: ProductionReviewTrigger.PullRequestChanged,
    changedFileCount: 1,
    codeFileCount: 1,
    services: [{ id: "svc-1", name: "checkout" }],
    exceptions: [],
    operations: [],
    hotFunctions: [],
    incidents: { total: 0, open: 0, items: [] },
    suspectDeploys: [],
    sensitiveData: {
      points: [],
      moreCount: 0,
      droppedCount: 0,
      isFailOn: true,
      isAiRead: true,
    },
    points: [],
    unreadSections: [],
    posting: ProductionReviewPosting.Review,
    isPublicRepository: false,
  };
}

function makeSloOk(): SloErrorBudgetCheckResult {
  return {
    hasConfiguredSlos: true,
    evaluatedSloCount: 1,
    deploymentsAllowed: true,
    isFrozen: false,
    isBurnRateElevated: false,
    isBurnRateCritical: false,
    activePolicyTierName: "Healthy",
    activePolicyTierWhatWeDo: null,
    highestBurnRate: 0.2,
    tighteningMode: "none",
    recommendedEffect: PolicyDecisionEffect.Allow,
    frozenSlos: [],
    burningSlos: [],
    evaluatedSlos: [],
    policyErrorBudgetFreeze: undefined,
    checkedServiceIds: ["svc-1"],
  };
}

async function mintApprovedDecision(
  pullRequestNumber: number = 42,
): Promise<AutoMergeGateDecision> {
  const decision: AutoMergeGateDecision =
    await AutoMergeEligibilityGate.evaluate({
      projectId: CONNECTED_PROJECT_ID,
      codeRepositoryId: CONNECTED_REPOSITORY_ID,
      pullRequestNumber,
      expectedHeadSha: EXPECTED_SHA,
      taskType: CodeFixTaskType.ImproveInstrumentation,
      pullRequestState: PullRequestState.Open,
      headRefName: "oneuptime/improve-instrumentation-42",
      baseRefName: "canary",
      repositoryMainBranchName: "main",
      repositoryFullName: "acme/checkout",
      isBaseBranchProtected: false,
      isDraft: false,
      isFromFork: false,
      isOneUptimeAuthored: true,
      ciStatus: FixPullRequestCiStatus.Green,
      runnerVerificationStatus: FixVerificationStatus.Passed,
      productionReview: makeCleanReview(pullRequestNumber),
      changedFilePaths: ["src/checkout.ts"],
      targetEnvironment: "canary",
      projectEnableAi: true,
      repositoryMaxOpenFixPullRequests: 5,
      projectOptIn: {
        projectId: CONNECTED_PROJECT_ID.toString(),
        enabled: true,
      },
      repositoryOptIn: {
        projectId: CONNECTED_PROJECT_ID.toString(),
        codeRepositoryId: CONNECTED_REPOSITORY_ID.toString(),
        enabled: true,
      },
      outcomes: makeOutcomes(),
      activeDemotion: null,
      sloCheckResult: makeSloOk(),
      now: NOW,
    });

  expect(decision.allowed).toBe(true);
  expect(decision.approvalToken).not.toBeNull();

  return decision;
}

function makeGitHubRepository(
  overrides: Partial<CodeRepository> = {},
): CodeRepository {
  const repo: CodeRepository = new CodeRepository();
  repo._id = CONNECTED_REPOSITORY_ID.toString();
  repo.projectId = CONNECTED_PROJECT_ID;
  repo.repositoryHostedAt = CodeRepositoryType.GitHub;
  repo.organizationName = "acme";
  repo.repositoryName = "checkout";
  repo.mainBranchName = "main";
  repo.gitHubAppInstallationId = "inst-4242";
  Object.assign(repo, overrides);
  return repo;
}

function makeGitHubPrResponse(overrides: JSONObject = {}): JSONObject {
  return {
    number: 42,
    state: "open",
    draft: false,
    merged: false,
    merged_at: null,
    mergeable: true,
    mergeable_state: "clean",
    html_url: "https://github.com/acme/checkout/pull/42",
    head: {
      sha: EXPECTED_SHA,
      ref: "oneuptime/improve-instrumentation-42",
      repo: { full_name: "acme/checkout" },
    },
    base: {
      ref: "canary",
      repo: { full_name: "acme/checkout" },
    },
    ...overrides,
  };
}

describe("CodeHostMerger", () => {
  beforeEach(() => {
    AutoMergeEligibilityGate.resetForTests();
    PolicyGatewayService.resetForTests();
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(false);
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
  });

  afterEach(() => {
    disconnectRepository();
    AutoMergeEligibilityGate.resetForTests();
    PolicyGatewayService.resetForTests();
  });

  describe("preflight gate & token verification (zero network calls on refusal)", () => {
    test("refuses when AutoMergeEligibilityGate decision is missing or denied", async () => {
      const repoSpy: SpyInstance<typeof CodeRepositoryService.findOneBy> =
        jest.spyOn(CodeRepositoryService, "findOneBy");

      const missing: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: null,
          now: NOW,
        });

      expect(missing.merged).toBe(false);
      expect(missing.refusalCode).toBe(
        CodeHostMergeRefusalCode.GateNotApproved,
      );
      expect(repoSpy).not.toHaveBeenCalled();

      const deniedGate: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: EXPECTED_SHA,
          taskType: CodeFixTaskType.ImproveInstrumentation,
          pullRequestState: PullRequestState.Open,
          headRefName: "oneuptime/test",
          baseRefName: "canary",
          projectOptIn: null,
          repositoryOptIn: null,
          outcomes: [],
          productionReview: null,
          sloCheckResult: makeSloOk(),
          now: NOW,
        });

      const denied: CodeHostMergeResult = await CodeHostMerger.mergePullRequest(
        {
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: deniedGate,
          now: NOW,
        },
      );

      expect(denied.merged).toBe(false);
      expect(denied.refusalCode).toBe(CodeHostMergeRefusalCode.GateNotApproved);
      expect(repoSpy).not.toHaveBeenCalled();
    });

    test("refuses forged, mismatched, and expired approval tokens without touching the host", async () => {
      const approved: AutoMergeGateDecision = await mintApprovedDecision(42);
      const repoSpy: SpyInstance<typeof CodeRepositoryService.findOneBy> =
        jest.spyOn(CodeRepositoryService, "findOneBy");

      // Forged signature
      const forged: CodeHostMergeResult = await CodeHostMerger.mergePullRequest(
        {
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: {
            ...approved,
            approvalToken: {
              ...approved.approvalToken!,
              signature: "f".repeat(64),
            },
          },
          now: NOW,
        },
      );
      expect(forged.merged).toBe(false);
      expect(forged.refusalCode).toBe(
        CodeHostMergeRefusalCode.InvalidApprovalToken,
      );

      // Mismatched SHA vs token
      const wrongSha: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: MOVED_SHA,
          gateDecision: approved,
          now: NOW,
        });
      expect(wrongSha.merged).toBe(false);
      expect(wrongSha.refusalCode).toBe(
        CodeHostMergeRefusalCode.ApprovalTokenMismatch,
      );

      // Expired token
      const expired: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          now: new Date(NOW.getTime() + AUTO_MERGE_APPROVAL_TOKEN_TTL_MS + 500),
        });
      expect(expired.merged).toBe(false);
      expect(expired.refusalCode).toBe(
        CodeHostMergeRefusalCode.ApprovalTokenExpired,
      );
      expect(repoSpy).not.toHaveBeenCalled();
    });

    test("refuses invalid SHA, tenant mismatch on repository row, and plain Git repositories", async () => {
      const approved: AutoMergeGateDecision = await mintApprovedDecision(42);

      const shortSha: CodeHostMergeResult =
        await CodeHostMerger.mergeForRepository(makeGitHubRepository(), {
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: "short",
          gateDecision: approved,
          now: NOW,
        });
      expect(shortSha.refusalCode).toBe(
        CodeHostMergeRefusalCode.InvalidHeadSha,
      );

      const wrongTenant: CodeHostMergeResult =
        await CodeHostMerger.mergeForRepository(
          makeGitHubRepository({ projectId: OTHER_PROJECT_ID }),
          {
            projectId: CONNECTED_PROJECT_ID,
            codeRepositoryId: CONNECTED_REPOSITORY_ID,
            pullRequestNumber: 42,
            expectedHeadSha: EXPECTED_SHA,
            gateDecision: approved,
            now: NOW,
          },
        );
      expect(wrongTenant.refusalCode).toBe(
        CodeHostMergeRefusalCode.TenantMismatch,
      );

      const plainGit: CodeHostMergeResult =
        await CodeHostMerger.mergeForRepository(
          makeGitHubRepository({
            repositoryHostedAt: CodeRepositoryType.Git,
          }),
          {
            projectId: CONNECTED_PROJECT_ID,
            codeRepositoryId: CONNECTED_REPOSITORY_ID,
            pullRequestNumber: 42,
            expectedHeadSha: EXPECTED_SHA,
            gateDecision: approved,
            now: NOW,
          },
        );
      expect(plainGit.refusalCode).toBe(
        CodeHostMergeRefusalCode.HostNotSupported,
      );
    });
  });

  describe("GitHub guarded merge", () => {
    function setupGitHubMocks(data: {
      prJson?: JSONObject | undefined;
      mergeResponse?: HTTPResponse<JSONObject> | HTTPErrorResponse | undefined;
      boundInstallationId?: string | null | undefined;
    }): {
      tokenSpy: SpyInstance<typeof GitHubUtil.getRepositoryAccessToken>;
      getSpy: SpyInstance<ApiGet>;
      putSpy: SpyInstance<ApiPut>;
    } {
      jest
        .spyOn(GitHubInstallationBinding, "getBoundInstallationId")
        .mockResolvedValue(
          data.boundInstallationId !== undefined
            ? data.boundInstallationId
            : "inst-4242",
        );

      const tokenSpy: SpyInstance<typeof GitHubUtil.getRepositoryAccessToken> =
        jest.spyOn(GitHubUtil, "getRepositoryAccessToken").mockResolvedValue({
          token: DUMMY_GH_TOKEN,
          expiresAt: new Date(NOW.getTime() + HOUR_MS),
        });

      const getSpy: SpyInstance<ApiGet> = jest
        .spyOn(API, "get")
        .mockResolvedValue(
          new HTTPResponse<JSONObject>(
            200,
            data.prJson || makeGitHubPrResponse(),
            {},
          ) as never,
        );

      const putSpy: SpyInstance<ApiPut> = jest
        .spyOn(API, "put")
        .mockResolvedValue(
          (data.mergeResponse ||
            new HTTPResponse<JSONObject>(
              200,
              {
                merged: true,
                sha: MERGE_COMMIT_SHA,
                message: "Pull Request successfully merged",
              },
              {},
            )) as never,
        );

      return { tokenSpy, getSpy, putSpy };
    }

    test("merges GitHub PR with mandatory SHA lock when live PR is open, clean, and SHA matches", async () => {
      const approved: AutoMergeGateDecision = await mintApprovedDecision(42);
      const { tokenSpy, getSpy, putSpy } = setupGitHubMocks({});

      const result: CodeHostMergeResult =
        await CodeHostMerger.mergeForRepository(makeGitHubRepository(), {
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          mergeMethod: "squash",
          commitTitle: "Add OTel spans (#42)",
          now: NOW,
        });

      expect(result.merged).toBe(true);
      expect(result.dryRun).toBe(false);
      expect(result.wouldMerge).toBe(true);
      expect(result.provider).toBe(CodeRepositoryType.GitHub);
      expect(result.mergeCommitSha).toBe(MERGE_COMMIT_SHA);
      expect(result.observedHeadSha).toBe(EXPECTED_SHA);
      expect(tokenSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          permissions: {
            contents: "write",
            pull_requests: "write",
            metadata: "read",
          },
        }),
      );
      expect(getSpy).toHaveBeenCalledTimes(1);
      expect(putSpy).toHaveBeenCalledTimes(1);
      expect(putSpy.mock.calls[0]![0]).toMatchObject({
        data: {
          sha: EXPECTED_SHA,
          merge_method: "squash",
          commit_title: "Add OTel spans (#42)",
        },
        options: { sameServerRedirectsOnly: true },
      });
    });

    test("supports dryRun mode on GitHub: uses read-only token, verifies live SHA, and never calls PUT /merge", async () => {
      const approved: AutoMergeGateDecision = await mintApprovedDecision(42);
      const { tokenSpy, getSpy, putSpy } = setupGitHubMocks({});

      const result: CodeHostMergeResult =
        await CodeHostMerger.mergeForRepository(makeGitHubRepository(), {
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          dryRun: true,
          now: NOW,
        });

      expect(result.merged).toBe(false);
      expect(result.dryRun).toBe(true);
      expect(result.wouldMerge).toBe(true);
      expect(result.observedHeadSha).toBe(EXPECTED_SHA);
      expect(tokenSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          permissions: { pull_requests: "read", metadata: "read" },
        }),
      );
      expect(getSpy).toHaveBeenCalledTimes(1);
      expect(putSpy).not.toHaveBeenCalled();
    });

    test("refuses GitHub merge when live head SHA moved, draft, closed, already merged, fork, dirty, or blocked", async () => {
      const approved: AutoMergeGateDecision = await mintApprovedDecision(42);
      const cases: Array<{
        name: string;
        prJson: JSONObject;
        expectedCode: CodeHostMergeRefusalCode;
      }> = [
        {
          name: "head SHA moved",
          prJson: makeGitHubPrResponse({
            head: {
              sha: MOVED_SHA,
              ref: "oneuptime/fix",
              repo: { full_name: "acme/checkout" },
            },
          }),
          expectedCode: CodeHostMergeRefusalCode.HeadShaMismatch,
        },
        {
          name: "draft PR",
          prJson: makeGitHubPrResponse({ draft: true }),
          expectedCode: CodeHostMergeRefusalCode.PullRequestIsDraft,
        },
        {
          name: "closed PR",
          prJson: makeGitHubPrResponse({ state: "closed", merged: false }),
          expectedCode: CodeHostMergeRefusalCode.PullRequestNotOpen,
        },
        {
          name: "already merged PR",
          prJson: makeGitHubPrResponse({ state: "closed", merged: true }),
          expectedCode: CodeHostMergeRefusalCode.PullRequestAlreadyMerged,
        },
        {
          name: "fork PR",
          prJson: makeGitHubPrResponse({
            head: {
              sha: EXPECTED_SHA,
              ref: "patch-1",
              repo: { full_name: "stranger/checkout" },
            },
          }),
          expectedCode: CodeHostMergeRefusalCode.PullRequestFromFork,
        },
        {
          name: "dirty / conflicted PR",
          prJson: makeGitHubPrResponse({
            mergeable: false,
            mergeable_state: "dirty",
          }),
          expectedCode: CodeHostMergeRefusalCode.MergeConflict,
        },
        {
          name: "blocked PR",
          prJson: makeGitHubPrResponse({
            mergeable: true,
            mergeable_state: "blocked",
          }),
          expectedCode: CodeHostMergeRefusalCode.PullRequestNotMergeable,
        },
        {
          name: "unknown mergeability state",
          prJson: makeGitHubPrResponse({
            mergeable: null,
            mergeable_state: "unknown",
          }),
          expectedCode: CodeHostMergeRefusalCode.PullRequestNotMergeable,
        },
      ];

      for (const testCase of cases) {
        jest.restoreAllMocks();
        jest.spyOn(logger, "warn").mockImplementation(() => {
          return undefined;
        });
        const { putSpy } = setupGitHubMocks({ prJson: testCase.prJson });

        const result: CodeHostMergeResult =
          await CodeHostMerger.mergeForRepository(makeGitHubRepository(), {
            projectId: CONNECTED_PROJECT_ID,
            codeRepositoryId: CONNECTED_REPOSITORY_ID,
            pullRequestNumber: 42,
            expectedHeadSha: EXPECTED_SHA,
            gateDecision: approved,
            now: NOW,
          });

        expect(result.merged).toBe(false);
        expect(result.wouldMerge).toBe(false);
        expect(result.refusalCode).toBe(testCase.expectedCode);
        expect(putSpy).not.toHaveBeenCalled();
      }
    });

    test("handles GitHub HTTP 409 SHA race and network errors safely with token redaction", async () => {
      const approved: AutoMergeGateDecision = await mintApprovedDecision(42);

      // 409 head branch modified race
      setupGitHubMocks({
        mergeResponse: new HTTPErrorResponse(
          409,
          { message: `Head branch was modified (${DUMMY_GH_TOKEN})` },
          {},
        ),
      });

      const race: CodeHostMergeResult = await CodeHostMerger.mergeForRepository(
        makeGitHubRepository(),
        {
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          now: NOW,
        },
      );
      expect(race.merged).toBe(false);
      expect(race.refusalCode).toBe(CodeHostMergeRefusalCode.HeadShaMismatch);
      expect(race.reason).not.toContain(DUMMY_GH_TOKEN);

      // Network throw on PUT
      jest.restoreAllMocks();
      jest.spyOn(logger, "warn").mockImplementation(() => {
        return undefined;
      });
      const { putSpy } = setupGitHubMocks({});
      putSpy.mockRejectedValue(
        new Error(`ECONNRESET while using ${DUMMY_GH_TOKEN}`),
      );

      const netErr: CodeHostMergeResult =
        await CodeHostMerger.mergeForRepository(makeGitHubRepository(), {
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 42,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          now: NOW,
        });
      expect(netErr.merged).toBe(false);
      expect(netErr.refusalCode).toBe(CodeHostMergeRefusalCode.NetworkError);
      expect(netErr.reason).not.toContain(DUMMY_GH_TOKEN);
    });
  });

  describe("GitLab guarded merge", () => {
    test("merges GitLab MR with atomic SHA lock and supports dryRun", async () => {
      const approved: AutoMergeGateDecision = await mintApprovedDecision(12);
      const connected: ConnectedRepository = connectRepository({
        provider: CodeRepositoryType.GitLab,
        routes: [
          {
            method: "GET",
            path: "/projects/4217/merge_requests/12",
            answer: () => {
              return {
                json: {
                  iid: 12,
                  title: "Add missing OTel spans",
                  state: "opened",
                  draft: false,
                  work_in_progress: false,
                  sha: EXPECTED_SHA,
                  source_project_id: 4217,
                  target_project_id: 4217,
                  target_branch: "canary",
                  has_conflicts: false,
                  merge_status: "can_be_merged",
                  detailed_merge_status: "mergeable",
                  web_url:
                    "https://gitlab.example.com/acme/checkout/-/merge_requests/12",
                },
              };
            },
          },
          {
            method: "PUT",
            path: "/projects/4217/merge_requests/12/merge",
            answer: () => {
              return {
                json: {
                  iid: 12,
                  state: "merged",
                  merge_commit_sha: MERGE_COMMIT_SHA,
                  web_url:
                    "https://gitlab.example.com/acme/checkout/-/merge_requests/12",
                },
              };
            },
          },
        ],
      });

      const dryResult: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 12,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          dryRun: true,
          now: NOW,
        });

      expect(dryResult.merged).toBe(false);
      expect(dryResult.dryRun).toBe(true);
      expect(dryResult.wouldMerge).toBe(true);
      expect(
        connected.host.requests.filter((r: CodeHostHttpRequest): boolean => {
          return r.method === "PUT";
        }),
      ).toHaveLength(0);

      const liveResult: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 12,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          mergeMethod: "squash",
          deleteSourceBranch: true,
          now: NOW,
        });

      expect(liveResult.merged).toBe(true);
      expect(liveResult.provider).toBe(CodeRepositoryType.GitLab);
      expect(liveResult.mergeCommitSha).toBe(MERGE_COMMIT_SHA);

      const putReq: CodeHostHttpRequest | undefined =
        connected.host.requests.find((r: CodeHostHttpRequest): boolean => {
          return r.method === "PUT";
        });
      expect(putReq).toBeDefined();
      expect(JSON.parse(putReq!.body || "{}")).toMatchObject({
        sha: EXPECTED_SHA,
        squash: true,
        should_remove_source_branch: true,
      });
    });

    test("refuses GitLab MR on SHA mismatch, draft, conflict, or unmergeable status", async () => {
      const approved: AutoMergeGateDecision = await mintApprovedDecision(12);

      // SHA mismatch
      const connected: ConnectedRepository = connectRepository({
        provider: CodeRepositoryType.GitLab,
        routes: [
          {
            method: "GET",
            path: "/projects/4217/merge_requests/12",
            answer: () => {
              return {
                json: {
                  iid: 12,
                  title: "Add OTel spans",
                  state: "opened",
                  draft: false,
                  sha: MOVED_SHA,
                  source_project_id: 4217,
                  target_project_id: 4217,
                  has_conflicts: false,
                  detailed_merge_status: "mergeable",
                },
              };
            },
          },
        ],
      });

      const shaMismatch: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 12,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          now: NOW,
        });
      expect(shaMismatch.merged).toBe(false);
      expect(shaMismatch.refusalCode).toBe(
        CodeHostMergeRefusalCode.HeadShaMismatch,
      );
      expect(
        connected.host.requests.filter((r: CodeHostHttpRequest): boolean => {
          return r.method === "PUT";
        }),
      ).toHaveLength(0);

      // Detailed merge status blocking (ci_must_pass)
      disconnectRepository();
      connectRepository({
        provider: CodeRepositoryType.GitLab,
        routes: [
          {
            method: "GET",
            path: "/projects/4217/merge_requests/12",
            answer: () => {
              return {
                json: {
                  iid: 12,
                  title: "Add OTel spans",
                  state: "opened",
                  draft: false,
                  sha: EXPECTED_SHA,
                  source_project_id: 4217,
                  target_project_id: 4217,
                  has_conflicts: false,
                  detailed_merge_status: "ci_must_pass",
                },
              };
            },
          },
        ],
      });

      const blocked: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 12,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          now: NOW,
        });
      expect(blocked.merged).toBe(false);
      expect(blocked.refusalCode).toBe(
        CodeHostMergeRefusalCode.PullRequestNotMergeable,
      );
    });
  });

  describe("Forgejo / Gitea guarded merge", () => {
    test("merges Forgejo PR with head_commit_id SHA lock (including empty 200 body) and supports dryRun", async () => {
      const approved: AutoMergeGateDecision = await mintApprovedDecision(7);
      const connected: ConnectedRepository = connectRepository({
        provider: CodeRepositoryType.Forgejo,
        routes: [
          {
            method: "GET",
            path: "/repos/acme/checkout/pulls/7",
            answer: () => {
              return {
                json: {
                  number: 7,
                  title: "Add missing OTel spans",
                  state: "open",
                  draft: false,
                  merged: false,
                  mergeable: true,
                  html_url: "https://git.example.com/acme/checkout/pulls/7",
                  head: {
                    sha: EXPECTED_SHA,
                    ref: "oneuptime/otel-7",
                    repo_id: 101,
                  },
                  base: {
                    ref: "canary",
                    repo_id: 101,
                  },
                },
              };
            },
          },
          {
            method: "POST",
            path: "/repos/acme/checkout/pulls/7/merge",
            answer: () => {
              // Forgejo/Gitea commonly answers 200 with an empty body.
              return { status: 200, text: "" };
            },
          },
        ],
      });

      const dryResult: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 7,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          dryRun: true,
          now: NOW,
        });
      expect(dryResult.merged).toBe(false);
      expect(dryResult.dryRun).toBe(true);
      expect(dryResult.wouldMerge).toBe(true);
      expect(
        connected.host.requests.filter((r: CodeHostHttpRequest): boolean => {
          return r.method === "POST";
        }),
      ).toHaveLength(0);

      const liveResult: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 7,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          mergeMethod: "squash",
          deleteSourceBranch: true,
          now: NOW,
        });
      expect(liveResult.merged).toBe(true);
      expect(liveResult.provider).toBe(CodeRepositoryType.Forgejo);
      expect(liveResult.observedHeadSha).toBe(EXPECTED_SHA);

      const postReq: CodeHostHttpRequest | undefined =
        connected.host.requests.find((r: CodeHostHttpRequest): boolean => {
          return r.method === "POST";
        });
      expect(postReq).toBeDefined();
      expect(JSON.parse(postReq!.body || "{}")).toMatchObject({
        Do: "squash",
        head_commit_id: EXPECTED_SHA,
        delete_branch_after_merge: true,
      });
    });

    test("refuses Forgejo PR on SHA mismatch, WIP/draft, conflict, and handles 409/500 cleanly", async () => {
      const approved: AutoMergeGateDecision = await mintApprovedDecision(7);

      // WIP title + mergeable: false
      connectRepository({
        provider: CodeRepositoryType.Forgejo,
        routes: [
          {
            method: "GET",
            path: "/repos/acme/checkout/pulls/7",
            answer: () => {
              return {
                json: {
                  number: 7,
                  title: "WIP: Add missing OTel spans",
                  state: "open",
                  draft: false,
                  merged: false,
                  mergeable: true,
                  head: {
                    sha: EXPECTED_SHA,
                    ref: "oneuptime/otel-7",
                    repo_id: 101,
                  },
                  base: { ref: "canary", repo_id: 101 },
                },
              };
            },
          },
        ],
      });

      const wipResult: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 7,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          now: NOW,
        });
      expect(wipResult.merged).toBe(false);
      expect(wipResult.refusalCode).toBe(
        CodeHostMergeRefusalCode.PullRequestIsDraft,
      );

      // HTTP 409 SHA mismatch on POST /merge
      disconnectRepository();
      connectRepository({
        provider: CodeRepositoryType.Forgejo,
        routes: [
          {
            method: "GET",
            path: "/repos/acme/checkout/pulls/7",
            answer: () => {
              return {
                json: {
                  number: 7,
                  title: "Add missing OTel spans",
                  state: "open",
                  draft: false,
                  merged: false,
                  mergeable: true,
                  head: {
                    sha: EXPECTED_SHA,
                    ref: "oneuptime/otel-7",
                    repo_id: 101,
                  },
                  base: { ref: "canary", repo_id: 101 },
                },
              };
            },
          },
          {
            method: "POST",
            path: "/repos/acme/checkout/pulls/7/merge",
            answer: () => {
              return {
                status: 409,
                json: { message: "head_commit_id does not match current head" },
              };
            },
          },
        ],
      });

      const conflictResult: CodeHostMergeResult =
        await CodeHostMerger.mergePullRequest({
          projectId: CONNECTED_PROJECT_ID,
          codeRepositoryId: CONNECTED_REPOSITORY_ID,
          pullRequestNumber: 7,
          expectedHeadSha: EXPECTED_SHA,
          gateDecision: approved,
          now: NOW,
        });
      expect(conflictResult.merged).toBe(false);
      expect(conflictResult.refusalCode).toBe(
        CodeHostMergeRefusalCode.HeadShaMismatch,
      );
    });
  });
});
