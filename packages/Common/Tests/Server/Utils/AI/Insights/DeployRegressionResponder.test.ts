import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import ChangeEvent from "../../../../../Models/AnalyticsModels/ChangeEvent";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import Project from "../../../../../Models/DatabaseModels/Project";
import AIInsightEvidence, {
  DeployRegressionInsightEvidence,
  DeployRegressionOffendingPullRequest,
  DeployRegressionPostedComment,
  DeployRegressionRevertProposalEvidence,
} from "../../../../../Types/AI/AIInsightEvidence";
import AIInsightStatus from "../../../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import { CodeTaskBlockerType } from "../../../../../Types/AI/CodeTask";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import {
  ProductionReviewPosting,
  ProductionReviewPullRequestContent,
} from "../../../../../Types/CodeRepository/ProductionReview";
import OneUptimeDate from "../../../../../Types/Date";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../../../Types/ObjectID";
import { ChangeEventAttribute } from "../../../../../Utils/Telemetry/ChangeEventFields";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import FixRunBudget from "../../../../../Server/Utils/AI/CodeFix/FixRunBudget";
import OpenPullRequestCap from "../../../../../Server/Utils/AI/CodeFix/OpenPullRequestCap";
import CodeTaskAccess from "../../../../../Server/Utils/AI/CodeTask/CodeTaskAccess";
import CodeTaskGate from "../../../../../Server/Utils/AI/CodeTask/CodeTaskGate";
import CodeTaskRuns from "../../../../../Server/Utils/AI/CodeTask/CodeTaskRuns";
import CodeTaskThread from "../../../../../Server/Utils/AI/CodeTask/CodeTaskThread";
import ChangeRollback, {
  KubernetesRollbackProposalResult,
} from "../../../../../Server/Utils/AI/Remediation/ChangeRollback";
import DeployRegressionResponder, {
  DEPLOY_REGRESSION_COMMENT_MARKER_PREFIX,
  MAX_PR_COMMENTS_PER_DEPLOY,
  DeployRegressionResponseResult,
  DeployRegressionRevertTriggerResult,
  buildDeployRegressionCommentMarker,
  buildDeployRegressionInsightUrl,
  buildGitRevertProposal,
  composeDeployRegressionComment,
  extractOffendingPullRequests,
  parsePullRequestNumberFromField,
} from "../../../../../Server/Utils/AI/SRE/Insights/DeployRegressionResponder";
import TelemetryAiFix from "../../../../../Server/Utils/AI/TelemetryAi/TelemetryAiFix";
import CodeHostCommits, {
  CodeHostCommitReader,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostCommits";
import {
  CodeHostComment,
  CodeHostCommitRange,
  CodeHostCommitSummary,
  CodeHostPullRequestSummary,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostTypes";
import GitHubInstallationBinding from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import ProductionReviewHosts, {
  PolledReviewHost,
  ProductionReviewHost,
} from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewHost";
import McpEventBroadcaster from "../../../../../Server/Utils/Mcp/McpEventBroadcaster";

/*
 * DeployRegressionResponder: routes DeployRegressionDetector findings to
 * offending PR resolution, opt-in privacy-gated PR alert comments,
 * deterministic Kubernetes rollback proposals, and one-click or opt-in auto
 * Git revert PR creation.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "7a1e7c20-0000-4000-8000-000000000001",
);
const INSIGHT_ID: ObjectID = new ObjectID(
  "7a1e7c20-0000-4000-8000-000000000002",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "7a1e7c20-0000-4000-8000-000000000003",
);
const CHANGE_ID: string = "7a1e7c20-0000-4000-8000-000000000004";
const REPO_ID: ObjectID = new ObjectID("7a1e7c20-0000-4000-8000-000000000005");
const CLUSTER_ID: string = "7a1e7c20-0000-4000-8000-000000000006";
const SUGGESTION_ID: ObjectID = new ObjectID(
  "7a1e7c20-0000-4000-8000-000000000007",
);
const RUN_ID: ObjectID = new ObjectID("7a1e7c20-0000-4000-8000-000000000008");
const USER_ID: ObjectID = new ObjectID("7a1e7c20-0000-4000-8000-000000000009");
const CURRENT_SHA: string = "a1b2c3d4e5f6789012345678901234567890abcd";
const PREVIOUS_SHA: string = "00112233445566778899aabbccddeeff00112233";
const DEPLOY_TIME: Date = new Date("2026-10-20T10:00:00.000Z");
const NOW: Date = new Date("2026-10-20T10:35:00.000Z");

function makeEvidence(
  overrides: Partial<DeployRegressionInsightEvidence> = {},
): DeployRegressionInsightEvidence {
  return {
    changeId: CHANGE_ID,
    changeTime: DEPLOY_TIME.toISOString(),
    changeTitle: "Deploy checkout 2.4.0",
    changeType: "deployment",
    version: "2.4.0",
    previousVersion: "2.3.9",
    commitSha: CURRENT_SHA.slice(0, 7),
    environment: "production",
    source: "github-actions",
    reasons: [
      "error rate rose from 0.2% to 4.5%",
      "p99 latency rose from 220 ms to 1.8 s",
    ],
    before: {
      durationMinutes: 30,
      spanCount: 10000,
      errorSpanCount: 20,
      p99Ms: 220,
      exceptionCount: 4,
    },
    after: {
      durationMinutes: 30,
      spanCount: 10000,
      errorSpanCount: 450,
      p99Ms: 1800,
      exceptionCount: 112,
    },
    newExceptionTypes: [
      { exceptionType: "NullPointerException", occurrenceCount: 84 },
    ],
    ...overrides,
  };
}

function makeInsight(
  overrides: Partial<AIInsight> = {},
  evidenceOverrides: Partial<DeployRegressionInsightEvidence> = {},
): AIInsight {
  const insight: AIInsight = new AIInsight();
  insight.id = INSIGHT_ID;
  insight.projectId = PROJECT_ID;
  insight.insightType = AIInsightType.DeployRegression;
  insight.status = AIInsightStatus.ActionRequired;
  insight.serviceName = "checkout";
  insight.telemetryServiceId = SERVICE_ID;
  insight.evidence = {
    deployRegression: makeEvidence(evidenceOverrides),
  } as AIInsightEvidence;

  return Object.assign(insight, overrides);
}

function makeProject(overrides: Partial<Project> = {}): Project {
  const project: Project = new Project();
  project.id = PROJECT_ID;
  project.enableAi = true;
  project.enableInsightFixTasks = false;

  return Object.assign(project, overrides);
}

function makeRepository(
  overrides: Partial<CodeRepository> = {},
): CodeRepository {
  const repo: CodeRepository = new CodeRepository();
  repo.id = REPO_ID;
  repo.projectId = PROJECT_ID;
  repo.name = "checkout";
  repo.repositoryHostedAt = CodeRepositoryType.GitHub;
  repo.organizationName = "acme";
  repo.repositoryName = "checkout";
  repo.mainBranchName = "main";
  repo.gitHubAppInstallationId = "inst-123";
  repo.isProductionReviewEnabled = true;
  repo.productionReviewPullRequestContent =
    ProductionReviewPullRequestContent.Review;

  return Object.assign(repo, overrides);
}

function makeChangeEvent(data: {
  id: string;
  time: Date;
  attributes: Record<string, unknown>;
  title?: string | undefined;
}): ChangeEvent {
  return {
    _id: data.id,
    time: data.time,
    eventType: "deployment",
    title: data.title || "Deploy checkout 2.4.0",
    primaryEntityId: SERVICE_ID.toString(),
    attributes: data.attributes,
  } as unknown as ChangeEvent;
}

function makeCommitReader(
  overrides: Partial<CodeHostCommitReader> = {},
): CodeHostCommitReader {
  const defaultRange: CodeHostCommitRange = {
    status: "ahead",
    totalCommits: 2,
    commits: [
      {
        sha: CURRENT_SHA,
        message: "Fix cart tax rounding (#412)",
        authorName: "Alice",
        authorLogin: "alice",
        date: "2026-10-20T09:50:00.000Z",
        pullRequestNumbers: [412],
      },
      {
        sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        message: "Refactor discount calc (#410)",
        authorName: "Bob",
        authorLogin: "bob",
        date: "2026-10-20T09:30:00.000Z",
        pullRequestNumbers: [410],
      },
    ],
    files: [],
    commitsTruncated: false,
    filesTruncated: false,
  };

  return {
    provider: CodeRepositoryType.GitHub,
    pullRequestTerm: "pull request",
    compare: jest.fn(async (): Promise<CodeHostCommitRange> => {
      return defaultRange;
    }),
    getCommit: jest.fn(async () => {
      return {
        commit: defaultRange.commits[0]!,
        files: [],
      };
    }),
    listPullRequestsForCommit: jest.fn(
      async (sha: string): Promise<Array<CodeHostPullRequestSummary>> => {
        if (sha === CURRENT_SHA) {
          return [
            {
              number: 412,
              title: "Fix cart tax rounding",
              authorLogin: "alice",
              mergedAt: "2026-10-20T09:52:00.000Z",
              url: "https://github.com/acme/checkout/pull/412",
            },
          ];
        }

        return [
          {
            number: 410,
            title: "Refactor discount calc",
            authorLogin: "bob",
            mergedAt: "2026-10-20T09:32:00.000Z",
            url: "https://github.com/acme/checkout/pull/410",
          },
        ];
      },
    ),
    ...overrides,
  };
}

function makeReviewHost(
  overrides: Partial<ProductionReviewHost> = {},
): ProductionReviewHost {
  let nextCommentId: number = 9001;

  return {
    provider: CodeRepositoryType.GitHub,
    pullRequestTerm: "pull request",
    getPullRequest: jest.fn() as never,
    listFiles: jest.fn() as never,
    isRepositoryPublic: jest.fn(async (): Promise<boolean | null> => {
      return false;
    }),
    writeComment: jest.fn(
      async (args: {
        pullRequest: { number: number; htmlUrl: string };
      }): Promise<CodeHostComment> => {
        const id: number = nextCommentId++;
        return {
          commentId: id,
          htmlUrl: `https://github.com/acme/checkout/pull/${args.pullRequest.number}#issuecomment-${id}`,
        };
      },
    ),
    getReviewCommand: jest.fn(async (): Promise<string | null> => {
      return null;
    }),
    ...overrides,
  };
}

describe("DeployRegressionResponder pure helpers", () => {
  test("parsePullRequestNumberFromField handles numbers, prefixes, host URLs, and rejects invalid inputs", () => {
    expect(parsePullRequestNumberFromField("42")).toBe(42);
    expect(parsePullRequestNumberFromField("#42")).toBe(42);
    expect(parsePullRequestNumberFromField("!42")).toBe(42);
    expect(
      parsePullRequestNumberFromField("https://github.com/acme/repo/pull/128"),
    ).toBe(128);
    expect(
      parsePullRequestNumberFromField(
        "https://gitlab.com/acme/group/repo/-/merge_requests/99?tab=diffs",
      ),
    ).toBe(99);
    expect(
      parsePullRequestNumberFromField("https://codeberg.org/acme/repo/pulls/7"),
    ).toBe(7);

    expect(parsePullRequestNumberFromField("")).toBeNull();
    expect(parsePullRequestNumberFromField(undefined)).toBeNull();
    expect(parsePullRequestNumberFromField("0")).toBeNull();
    expect(parsePullRequestNumberFromField("-5")).toBeNull();
    expect(parsePullRequestNumberFromField("not-a-pr")).toBeNull();
    expect(parsePullRequestNumberFromField("999999999999")).toBeNull();
  });

  test("buildDeployRegressionCommentMarker sanitizes id and uses stable prefix", () => {
    const marker: string = buildDeployRegressionCommentMarker(
      `${CHANGE_ID} --> <script>`,
    );

    expect(marker.startsWith(DEPLOY_REGRESSION_COMMENT_MARKER_PREFIX)).toBe(
      true,
    );
    expect(marker).toBe(
      `${DEPLOY_REGRESSION_COMMENT_MARKER_PREFIX}${CHANGE_ID}-script -->`,
    );
    expect(marker.slice(4, -4)).not.toContain("--");
  });

  test("buildDeployRegressionInsightUrl joins dashboard base cleanly", () => {
    expect(
      buildDeployRegressionInsightUrl({
        projectId: PROJECT_ID,
        insightId: INSIGHT_ID,
        dashboardUrl: "https://oneuptime.com/dashboard///",
      }),
    ).toBe(
      `https://oneuptime.com/dashboard/${PROJECT_ID.toString()}/ai/insights/${INSIGHT_ID.toString()}`,
    );
  });

  test("extractOffendingPullRequests dedupes, merges PR metadata, and enforces caps", () => {
    const commits: Array<CodeHostCommitRange["commits"][number]> = [];
    const byCommit: Map<string, Array<CodeHostPullRequestSummary>> = new Map();

    for (let i: number = 1; i <= 12; i++) {
      const sha: string = `${String(i).padStart(40, "a")}`;
      commits.push({
        sha,
        message: `Change ${i} (#${100 + i})`,
        authorName: "Dev",
        pullRequestNumbers: [100 + i, 101], // 101 repeats across every commit
      });
      byCommit.set(sha, [
        {
          number: 100 + i,
          title: `PR ${100 + i}`,
          authorLogin: `dev${i}`,
          url: `https://github.com/acme/checkout/pull/${100 + i}`,
        },
      ]);
    }

    const result: ReturnType<typeof extractOffendingPullRequests> =
      extractOffendingPullRequests({
        range: {
          status: "ahead",
          totalCommits: 12,
          commits,
          files: [],
          commitsTruncated: false,
          filesTruncated: false,
        },
        pullRequestsByCommit: byCommit,
        maxPullRequests: 5,
        maxRevertCommits: 6,
      });

    expect(result.isRollbackOrNoop).toBe(false);
    expect(result.pullRequests).toHaveLength(5);
    expect(result.revertCommitShas).toHaveLength(6);
    expect(result.pullRequests[0]).toEqual({
      number: 101,
      title: "PR 101",
      authorLogin: "dev1",
      url: "https://github.com/acme/checkout/pull/101",
      commitShas: commits.map((c: CodeHostCommitSummary): string => {
        return c.sha;
      }),
    });
  });

  test("extractOffendingPullRequests treats behind/identical compare ranges as rollback/no-op", () => {
    for (const status of ["behind", "identical"] as const) {
      const result: ReturnType<typeof extractOffendingPullRequests> =
        extractOffendingPullRequests({
          range: {
            status,
            totalCommits: 0,
            commits: [],
            files: [],
            commitsTruncated: false,
            filesTruncated: false,
          },
          explicitPullRequestNumber: 99,
          fallbackCommitSha: CURRENT_SHA,
        });

      expect(result).toEqual({
        pullRequests: [],
        revertCommitShas: [],
        isRollbackOrNoop: true,
      });
    }
  });

  test("composeDeployRegressionComment posts full structured aggregate alert on private repo and sanitizes untrusted text", () => {
    const comment: string = composeDeployRegressionComment({
      evidence: makeEvidence({
        changeTitle: "Deploy @everyone https://evil.example/phish | pipe",
        reasons: ["error rate spiked at @admin www.evil.example"],
        newExceptionTypes: [
          {
            exceptionType: "CustomError@here",
            occurrenceCount: 12,
          },
        ],
      }),
      serviceName: "checkout-@oncall",
      insightUrl: "https://oneuptime.com/dashboard/p/ai/insights/i",
      productName: "OneUptime",
      posting: ProductionReviewPosting.Review,
      pullRequestTerm: "pull request",
      commitSha: CURRENT_SHA,
      rollbackProposal: {
        status: "Proposed",
        namespace: "prod",
        deploymentName: "checkout",
        command: "kubectl rollout undo deployment/checkout -n prod",
        gitOpsWarning: "Argo CD Application checkout may reconcile this back.",
      },
      isPublicRepository: false,
    });

    expect(comment).toContain(buildDeployRegressionCommentMarker(CHANGE_ID));
    expect(comment).toContain("Production regression detected after deploy");
    expect(comment).toContain("| Error rate |");
    expect(comment).toContain("4.5%");
    expect(comment).toContain("1.8 s");
    expect(comment).toContain(
      "kubectl rollout undo deployment/checkout -n prod",
    );
    expect(comment).toContain(
      "Argo CD Application checkout may reconcile this back.",
    );
    expect(comment).toContain(
      "[View insight in OneUptime](https://oneuptime.com/dashboard/p/ai/insights/i)",
    );

    // Mentions and injected URLs in telemetry must be neutralized with WORD_JOINER.
    expect(comment).not.toContain("@everyone");
    expect(comment).not.toContain("@admin");
    expect(comment).not.toContain("@oncall");
    expect(comment).not.toContain("@here");
    expect(comment).not.toContain("https://evil.example");
    expect(comment).not.toContain("www.evil.example");
  });

  test("composeDeployRegressionComment writes its lists as Markdown bullets, each value escaped once", () => {
    const comment: string = composeDeployRegressionComment({
      evidence: makeEvidence({
        reasons: ["error_rate rose *sharply*", "p99 latency rose to 1.8 s"],
        newExceptionTypes: [
          { exceptionType: "NullPointerException", occurrenceCount: 1240 },
        ],
      }),
      serviceName: "checkout",
      insightUrl: "https://oneuptime.com/dashboard/p/ai/insights/i",
      productName: "OneUptime",
      posting: ProductionReviewPosting.Review,
      pullRequestTerm: "pull request",
      commitSha: CURRENT_SHA,
      rollbackProposal: {
        status: "Proposed",
        namespace: "prod",
        deploymentName: "checkout",
        command: "kubectl rollout undo deployment/checkout -n prod",
        gitOpsWarning: "Argo CD may sync it back.",
      },
      isPublicRepository: false,
    });

    // Once: a "*" gets one backslash, and "_" inside a word starts nothing.
    expect(comment).toContain(
      "**What moved**\n- error_rate rose \\*sharply\\*\n- p99 latency rose to 1.8 s",
    );
    expect(comment).toContain(
      "**New exception types**\n- `NullPointerException` (1,240)",
    );
    expect(comment).toContain(
      "**Remediation**\n- A Kubernetes rollback (`kubectl rollout undo deployment/checkout -n prod`) for `prod/checkout` is waiting for approval in OneUptime.\n- GitOps note: Argo CD may sync it back.",
    );
  });

  test("composeDeployRegressionComment link-only mode hides all production telemetry on public/unknown repos", () => {
    const comment: string = composeDeployRegressionComment({
      evidence: makeEvidence(),
      serviceName: "secret-billing-service",
      insightUrl: "https://oneuptime.com/dashboard/p/ai/insights/i",
      productName: "OneUptime",
      posting: ProductionReviewPosting.Link,
      pullRequestTerm: "merge request",
      commitSha: CURRENT_SHA,
      rollbackProposal: {
        status: "Proposed",
        namespace: "internal-prod",
        deploymentName: "billing-api",
        command: "kubectl rollout undo deployment/billing-api -n internal-prod",
      },
      isPublicRepository: true,
    });

    expect(comment).toContain(buildDeployRegressionCommentMarker(CHANGE_ID));
    expect(comment).toContain("after this merge request shipped");
    expect(comment).toContain(
      "[View insight in OneUptime](https://oneuptime.com/dashboard/p/ai/insights/i)",
    );
    expect(comment).toContain(
      "Production telemetry is not posted on public repositories by default.",
    );

    // Zero telemetry, service names, exception types, commits, or k8s details may leak.
    expect(comment).not.toContain("secret-billing-service");
    expect(comment).not.toContain("NullPointerException");
    expect(comment).not.toContain("4.5%");
    expect(comment).not.toContain("1.8 s");
    expect(comment).not.toContain(CURRENT_SHA.slice(0, 7));
    expect(comment).not.toContain("internal-prod");
    expect(comment).not.toContain("billing-api");
  });

  test("buildGitRevertProposal creates deterministic CodeRequest prompt with commits and PRs", () => {
    const prs: Array<DeployRegressionOffendingPullRequest> = [
      { number: 412, commitShas: [CURRENT_SHA] },
      { number: 410, commitShas: ["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"] },
    ];

    const proposal: DeployRegressionRevertProposalEvidence =
      buildGitRevertProposal({
        serviceName: "checkout",
        evidence: makeEvidence(),
        repository: {
          id: REPO_ID.toString(),
          fullName: "acme/checkout",
          mainBranchName: "main",
          provider: CodeRepositoryType.GitLab,
        },
        commitSha: CURRENT_SHA,
        previousCommitSha: PREVIOUS_SHA,
        revertCommitShas: [
          CURRENT_SHA,
          "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        ],
        offendingPullRequests: prs,
      });

    expect(proposal.status).toBe("Available");
    expect(proposal.pullRequestNumbers).toEqual([412, 410]);
    expect(proposal.revertCommitShas).toEqual([
      CURRENT_SHA,
      "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    ]);
    expect(proposal.requestMessage).toContain("merge request");
    expect(proposal.requestMessage).toContain("!412, !410");
    expect(proposal.requestMessage).toContain(CURRENT_SHA);
    expect(proposal.requestMessage).toContain(PREVIOUS_SHA);
    expect(proposal.requestMessage).toContain("git revert");
  });
});

describe("DeployRegressionResponder.respond", () => {
  beforeEach(() => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest.spyOn(GlobalCache, "setStringIfNotExists").mockResolvedValue(true);
    jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined);
    jest.spyOn(AIInsightService, "updateOneById").mockResolvedValue(1);
    jest
      .spyOn(GitHubInstallationBinding, "isInstallationBoundToProject")
      .mockResolvedValue(true);
    jest
      .spyOn(TelemetryAiFix, "findActiveTaskIdForInsight")
      .mockResolvedValue(null);
    jest.spyOn(FixRunBudget, "getBudgetStatus").mockResolvedValue({
      allowed: true,
      limit: 25,
      paused: false,
      runsToday: 0,
    });
    jest.spyOn(OpenPullRequestCap, "checkForRepository").mockResolvedValue({
      allowed: true,
      limit: 5,
      paused: false,
      openCount: 0,
    });
    jest.spyOn(CodeTaskGate, "getBlocker").mockResolvedValue(null);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function mockDefaultDeployEvents(): void {
    jest
      .spyOn(ChangeEventService, "findBy")
      .mockImplementation(async (args: { query: Record<string, unknown> }) => {
        if (args.query["_id"]) {
          return [
            makeChangeEvent({
              id: CHANGE_ID,
              time: DEPLOY_TIME,
              attributes: {
                [ChangeEventAttribute.CommitSha]: CURRENT_SHA,
                [ChangeEventAttribute.RepositoryUrl]:
                  "https://github.com/acme/checkout",
                [ChangeEventAttribute.Environment]: "production",
              },
            }),
          ];
        }

        // Previous deploy lookup (LessThan)
        return [
          makeChangeEvent({
            id: "7a1e7c20-0000-4000-8000-000000000099",
            time: new Date("2026-10-20T08:00:00.000Z"),
            attributes: {
              [ChangeEventAttribute.CommitSha]: PREVIOUS_SHA,
              [ChangeEventAttribute.RepositoryUrl]:
                "https://github.com/acme/checkout",
              [ChangeEventAttribute.Environment]: "production",
            },
          }),
        ];
      });
  }

  test("master kill switch (enableAi === false) does nothing", async () => {
    const changeSpy: SpyInstance<typeof ChangeEventService.findBy> = jest.spyOn(
      ChangeEventService,
      "findBy",
    );
    const rollbackSpy: SpyInstance<
      typeof ChangeRollback.proposeKubernetesRollback
    > = jest.spyOn(ChangeRollback, "proposeKubernetesRollback");

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableAi: false, enableInsightFixTasks: true }),
      });

    expect(result).toEqual({});
    expect(changeSpy).not.toHaveBeenCalled();
    expect(rollbackSpy).not.toHaveBeenCalled();
  });

  test("Kubernetes rollout: proposes deterministic ChangeRollback, posts PR comments, and does NOT open Git revert PR", async () => {
    mockDefaultDeployEvents();
    const repo: CodeRepository = makeRepository();
    jest.spyOn(CodeRepositoryService, "findBy").mockResolvedValue([repo]);
    const reader: CodeHostCommitReader = makeCommitReader();
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(reader);
    const reviewHost: ProductionReviewHost = makeReviewHost();
    jest.spyOn(ProductionReviewHosts, "gitHub").mockReturnValue(reviewHost);

    const k8sResult: KubernetesRollbackProposalResult = {
      status: "Proposed",
      suggestionId: SUGGESTION_ID,
      aiRunId: RUN_ID,
      clusterName: "prod-us-east",
      command: "kubectl rollout undo deployment/checkout -n prod",
      gitOpsWarning: "Argo CD Application checkout may put this back.",
      target: {
        change: {
          id: CHANGE_ID,
          time: DEPLOY_TIME,
          eventType: "deployment",
          title: "Deploy checkout 2.4.0",
          serviceId: SERVICE_ID.toString(),
          fields: {
            kubernetesClusterId: CLUSTER_ID,
            kubernetesNamespace: "prod",
            kubernetesDeployment: "checkout",
          },
        },
        kubernetesClusterId: CLUSTER_ID,
        namespace: "prod",
        deploymentName: "checkout",
      },
    };

    jest
      .spyOn(ChangeRollback, "proposeKubernetesRollback")
      .mockResolvedValue(k8sResult);
    const startAutoSpy: SpyInstance<typeof CodeTaskRuns.startForOneUptime> =
      jest.spyOn(CodeTaskRuns, "startForOneUptime");

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: true }),
      });

    expect(result.rollbackSuggestionId).toEqual(SUGGESTION_ID);
    expect(result.fixAiRunId).toBeUndefined();
    expect(startAutoSpy).not.toHaveBeenCalled();

    expect(result.response?.kubernetesRollback).toEqual(
      expect.objectContaining({
        status: "Proposed",
        suggestionId: SUGGESTION_ID.toString(),
        command: "kubectl rollout undo deployment/checkout -n prod",
        namespace: "prod",
        deploymentName: "checkout",
      }),
    );
    expect(result.response?.gitRevert).toBeUndefined();
    expect(
      result.response?.offendingPullRequests.map(
        (pr: DeployRegressionOffendingPullRequest): number => {
          return pr.number;
        },
      ),
    ).toEqual([412, 410]);
    expect(result.response?.commentedPullRequests).toHaveLength(2);
    expect(reviewHost.writeComment).toHaveBeenCalledTimes(2);
    const firstCommentBody: string = (reviewHost.writeComment as jest.Mock).mock
      .calls[0]![0]
      ? (
          (reviewHost.writeComment as jest.Mock).mock.calls[0]![0] as {
            body: string;
          }
        ).body
      : "";
    expect(firstCommentBody).toContain(
      "kubectl rollout undo deployment/checkout -n prod",
    );
    expect(firstCommentBody).toContain(
      "Argo CD Application checkout may put this back.",
    );
    expect(AIInsightService.updateOneById).toHaveBeenCalledTimes(1);
  });

  test("non-Kubernetes deploy with enableInsightFixTasks false prepares one-click Git revert proposal without auto-queuing", async () => {
    mockDefaultDeployEvents();
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([makeRepository()]);
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(makeCommitReader());
    jest
      .spyOn(ProductionReviewHosts, "gitHub")
      .mockReturnValue(makeReviewHost());
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "This change names no Kubernetes Deployment.",
    });
    const startAutoSpy: SpyInstance<typeof CodeTaskRuns.startForOneUptime> =
      jest.spyOn(CodeTaskRuns, "startForOneUptime");

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: false }),
      });

    expect(result.fixAiRunId).toBeUndefined();
    expect(startAutoSpy).not.toHaveBeenCalled();
    expect(result.response?.kubernetesRollback?.status).toBe(
      "NotKubernetesRollout",
    );
    expect(result.response?.gitRevert).toEqual(
      expect.objectContaining({
        status: "Available",
        codeRepositoryId: REPO_ID.toString(),
        repositoryFullName: "acme/checkout",
        pullRequestNumbers: [412, 410],
      }),
    );
    expect(result.response?.gitRevert?.requestMessage).toContain(CURRENT_SHA);
  });

  test("non-Kubernetes deploy with enableInsightFixTasks true auto-queues Git revert PR via CodeTaskRuns.startForOneUptime", async () => {
    mockDefaultDeployEvents();
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([makeRepository()]);
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(makeCommitReader());
    const reviewHost: ProductionReviewHost = makeReviewHost();
    jest.spyOn(ProductionReviewHosts, "gitHub").mockReturnValue(reviewHost);
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "No Kubernetes Deployment.",
    });

    const createdRun: AIRun = new AIRun();
    createdRun.id = RUN_ID;
    const startAutoSpy: SpyInstance<typeof CodeTaskRuns.startForOneUptime> =
      jest
        .spyOn(CodeTaskRuns, "startForOneUptime")
        .mockResolvedValue(createdRun);
    const publishDeploySpy: SpyInstance<
      typeof McpEventBroadcaster.publishDeployRegression
    > = jest.spyOn(McpEventBroadcaster, "publishDeployRegression");

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: true }),
      });

    expect(publishDeploySpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        insightId: INSIGHT_ID,
        repositoryFullName: "acme/checkout",
      }),
    );
    expect(result.fixAiRunId).toEqual(RUN_ID);
    expect(result.response?.gitRevert?.status).toBe("Queued");
    expect(result.response?.gitRevert?.aiRunId).toBe(RUN_ID.toString());
    expect(startAutoSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        triggeredByAiInsightId: INSIGHT_ID,
      }),
    );
    const postedBody: string = (
      (reviewHost.writeComment as jest.Mock).mock.calls[0]![0] as {
        body: string;
      }
    ).body;
    expect(postedBody).toContain("queued a Git revert pull request task");
  });

  test("auto Git revert PR respects FixRunBudget, OpenPullRequestCap, and CodeTaskGate blockers", async () => {
    mockDefaultDeployEvents();
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([
        makeRepository({ isProductionReviewEnabled: false }),
      ]);
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(makeCommitReader());
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "No Kubernetes Deployment.",
    });
    const startAutoSpy: SpyInstance<typeof CodeTaskRuns.startForOneUptime> =
      jest.spyOn(CodeTaskRuns, "startForOneUptime");

    // 1. Over daily fix budget
    jest.spyOn(FixRunBudget, "getBudgetStatus").mockResolvedValueOnce({
      allowed: false,
      limit: 5,
      paused: false,
      runsToday: 5,
    });
    const budgetResult: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: true }),
      });
    expect(budgetResult.fixAiRunId).toBeUndefined();
    expect(budgetResult.response?.gitRevert?.status).toBe("Available");

    // 2. Repository at open-PR cap
    jest.spyOn(OpenPullRequestCap, "checkForRepository").mockResolvedValueOnce({
      allowed: false,
      limit: 2,
      paused: false,
      openCount: 2,
    });
    const capResult: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: true }),
      });
    expect(capResult.fixAiRunId).toBeUndefined();
    expect(capResult.response?.gitRevert?.status).toBe("Available");

    // 3. CodeTaskGate blocker (e.g. Runner offline)
    jest.spyOn(CodeTaskGate, "getBlocker").mockResolvedValueOnce({
      type: CodeTaskBlockerType.RunnerNotOnline,
      message: "No Runner is online.",
    });
    const gateResult: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: true }),
      });
    expect(gateResult.fixAiRunId).toBeUndefined();
    expect(gateResult.response?.gitRevert?.status).toBe("Available");
    expect(gateResult.response?.gitRevert?.reason).toContain(
      "No Runner is online",
    );

    expect(startAutoSpy).not.toHaveBeenCalled();
  });

  test("auto Git revert PR dedupes via active task, Valkey fence, and releases fence on transient error", async () => {
    mockDefaultDeployEvents();
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([
        makeRepository({ isProductionReviewEnabled: false }),
      ]);
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(makeCommitReader());
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "No Kubernetes Deployment.",
    });
    const startAutoSpy: SpyInstance<typeof CodeTaskRuns.startForOneUptime> =
      jest.spyOn(CodeTaskRuns, "startForOneUptime");

    // Active task already exists -> AlreadyQueued
    jest
      .spyOn(TelemetryAiFix, "findActiveTaskIdForInsight")
      .mockResolvedValueOnce(RUN_ID.toString());
    const activeResult: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: true }),
      });
    expect(activeResult.response?.gitRevert?.status).toBe("AlreadyQueued");
    expect(activeResult.fixAiRunId).toEqual(RUN_ID);
    expect(startAutoSpy).not.toHaveBeenCalled();

    // Distributed Valkey fence already held -> AlreadyQueued
    jest
      .spyOn(GlobalCache, "setStringIfNotExists")
      .mockResolvedValueOnce(false);
    const fencedResult: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: true }),
      });
    expect(fencedResult.response?.gitRevert?.status).toBe("AlreadyQueued");
    expect(startAutoSpy).not.toHaveBeenCalled();

    // Transient error during startForOneUptime releases cache fence
    startAutoSpy.mockRejectedValueOnce(new Error("transient DB error"));
    const failedResult: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: true }),
      });
    expect(failedResult.fixAiRunId).toBeUndefined();
    expect(failedResult.response?.gitRevert?.status).toBe("Available");
    expect(GlobalCache.deleteKey).toHaveBeenCalledWith(
      "deploy-regression-revert-pr",
      `${PROJECT_ID.toString()}:${REPO_ID.toString()}:${CHANGE_ID}`,
    );
  });

  test("PR alert comments enforce repository opt-in (isProductionReviewEnabled === true)", async () => {
    mockDefaultDeployEvents();
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([
        makeRepository({ isProductionReviewEnabled: false }),
      ]);
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(makeCommitReader());
    const hostSpy: SpyInstance<typeof ProductionReviewHosts.gitHub> =
      jest.spyOn(ProductionReviewHosts, "gitHub");
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "No K8s.",
    });

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: false }),
      });

    expect(hostSpy).not.toHaveBeenCalled();
    expect(result.response?.commentedPullRequests).toEqual([]);
    expect(result.response?.commentSkipReason).toContain("opted in");
  });

  test("public-repo privacy rules: public and unknown visibility post link-only; ReviewEvenIfPublic overrides", async () => {
    mockDefaultDeployEvents();
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(makeCommitReader());
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "No K8s.",
    });

    // 1. Public repository with default Review setting -> Link-only
    const publicHost: ProductionReviewHost = makeReviewHost({
      isRepositoryPublic: jest.fn(async () => {
        return true;
      }),
    });
    jest.spyOn(CodeRepositoryService, "findBy").mockResolvedValueOnce([
      makeRepository({
        productionReviewPullRequestContent:
          ProductionReviewPullRequestContent.Review,
      }),
    ]);
    jest.spyOn(ProductionReviewHosts, "gitHub").mockReturnValueOnce(publicHost);

    const publicResult: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject(),
      });
    expect(publicResult.response?.commentedPullRequests[0]?.posting).toBe(
      "Link",
    );
    const publicBody: string = (
      (publicHost.writeComment as jest.Mock).mock.calls[0]![0] as {
        body: string;
      }
    ).body;
    expect(publicBody).not.toContain("checkout");
    expect(publicBody).not.toContain("NullPointerException");

    // 2. Unknown visibility (null) -> fail-closed Link-only
    const unknownHost: ProductionReviewHost = makeReviewHost({
      isRepositoryPublic: jest.fn(async () => {
        return null;
      }),
    });
    jest.spyOn(CodeRepositoryService, "findBy").mockResolvedValueOnce([
      makeRepository({
        productionReviewPullRequestContent:
          ProductionReviewPullRequestContent.Review,
      }),
    ]);
    jest
      .spyOn(ProductionReviewHosts, "gitHub")
      .mockReturnValueOnce(unknownHost);

    const unknownResult: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject(),
      });
    expect(unknownResult.response?.commentedPullRequests[0]?.posting).toBe(
      "Link",
    );

    // 3. Public repository with explicit ReviewEvenIfPublic -> full structured Review
    const optPublicHost: ProductionReviewHost = makeReviewHost({
      isRepositoryPublic: jest.fn(async () => {
        return true;
      }),
    });
    jest.spyOn(CodeRepositoryService, "findBy").mockResolvedValueOnce([
      makeRepository({
        productionReviewPullRequestContent:
          ProductionReviewPullRequestContent.ReviewEvenIfPublic,
      }),
    ]);
    jest
      .spyOn(ProductionReviewHosts, "gitHub")
      .mockReturnValueOnce(optPublicHost);

    const optPublicResult: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject(),
      });
    expect(optPublicResult.response?.commentedPullRequests[0]?.posting).toBe(
      "Review",
    );
    const optPublicBody: string = (
      (optPublicHost.writeComment as jest.Mock).mock.calls[0]![0] as {
        body: string;
      }
    ).body;
    expect(optPublicBody).toContain("NullPointerException");
  });

  test("PR comment dedupe skips previously commented PRs, honors Valkey fence, caps per deploy, and releases fence on failure", async () => {
    mockDefaultDeployEvents();
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([makeRepository()]);
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "No K8s.",
    });

    /*
     * 8 offending PRs: #1 already in DB evidence, #2 blocked by Valkey fence,
     * #3 throws transient error (releases fence), #4..#7 succeed -> capped at 5 total (1 existing + 4 new).
     */
    const commits: Array<CodeHostCommitSummary> = [1, 2, 3, 4, 5, 6, 7, 8].map(
      (n: number): CodeHostCommitSummary => {
        return {
          sha: `${String(n).padStart(40, "c")}`,
          message: `PR #${n}`,
          authorName: "Dev",
          pullRequestNumbers: [n],
        };
      },
    );
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(
      makeCommitReader({
        compare: jest.fn(async (): Promise<CodeHostCommitRange> => {
          return {
            status: "ahead",
            totalCommits: 8,
            commits,
            files: [],
            commitsTruncated: false,
            filesTruncated: false,
          };
        }),
        listPullRequestsForCommit: jest.fn(async () => {
          return [];
        }),
      }),
    );

    jest
      .spyOn(GlobalCache, "setStringIfNotExists")
      .mockImplementation(
        async (_ns: string, key: string): Promise<boolean> => {
          // Block PR #2 via Valkey dedupe fence
          return !key.endsWith(":2");
        },
      );

    const reviewHost: ProductionReviewHost = makeReviewHost({
      writeComment: jest.fn(
        async (args: {
          pullRequest: { number: number; htmlUrl: string };
        }): Promise<CodeHostComment> => {
          if (args.pullRequest.number === 3) {
            throw new Error("GitHub 502");
          }
          return {
            commentId: 8000 + args.pullRequest.number,
            htmlUrl: `https://github.com/acme/checkout/pull/${args.pullRequest.number}#comment`,
          };
        },
      ),
    });
    jest.spyOn(ProductionReviewHosts, "gitHub").mockReturnValue(reviewHost);

    const insightWithPriorComment: AIInsight = makeInsight(
      {},
      {
        response: {
          respondedAt: "2026-10-20T10:20:00.000Z",
          offendingPullRequests: [{ number: 1, commitShas: [commits[0]!.sha] }],
          commentedPullRequests: [
            {
              pullRequestNumber: 1,
              commentId: 7001,
              commentUrl: "https://github.com/acme/checkout/pull/1#comment",
              posting: "Review",
              postedAt: "2026-10-20T10:20:00.000Z",
            },
          ],
        },
      },
    );

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: insightWithPriorComment,
        project: makeProject(),
      });

    expect(result.response?.commentedPullRequests).toHaveLength(
      MAX_PR_COMMENTS_PER_DEPLOY,
    );
    expect(
      result.response?.commentedPullRequests.map(
        (c: DeployRegressionPostedComment): number => {
          return c.pullRequestNumber;
        },
      ),
    ).toEqual([1, 4, 5, 6, 7]);
    // PR #3 failed -> its dedupe key must be released so a retry can post it.
    expect(GlobalCache.deleteKey).toHaveBeenCalledWith(
      "deploy-regression-pr-comment",
      `${PROJECT_ID.toString()}:${REPO_ID.toString()}:${CHANGE_ID}:3`,
    );
  });

  test("tenant isolation: unbound GitHub installation refuses commit reads and PR comments", async () => {
    mockDefaultDeployEvents();
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([makeRepository()]);
    jest
      .spyOn(GitHubInstallationBinding, "isInstallationBoundToProject")
      .mockResolvedValue(false);
    const gitHubCommitsSpy: SpyInstance<typeof CodeHostCommits.gitHub> =
      jest.spyOn(CodeHostCommits, "gitHub");
    const gitHubHostSpy: SpyInstance<typeof ProductionReviewHosts.gitHub> =
      jest.spyOn(ProductionReviewHosts, "gitHub");
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "No K8s.",
    });

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject(),
      });

    expect(gitHubCommitsSpy).not.toHaveBeenCalled();
    expect(gitHubHostSpy).not.toHaveBeenCalled();
    expect(result.response?.offendingPullRequests).toEqual([]);
    expect(result.response?.commentedPullRequests).toEqual([]);
  });

  test("GitLab repository uses CodeHostCommits.openForRepository and ProductionReviewHosts.openPolled, and falls back to getCommit when compare fails", async () => {
    mockDefaultDeployEvents();
    const gitLabRepo: CodeRepository = makeRepository({
      repositoryHostedAt: CodeRepositoryType.GitLab,
    });
    delete gitLabRepo.gitHubAppInstallationId;
    jest.spyOn(CodeRepositoryService, "findBy").mockResolvedValue([gitLabRepo]);

    // Override ChangeEvent to have a GitLab URL so GitLab repo matches via repositoryUrl path
    jest
      .spyOn(ChangeEventService, "findBy")
      .mockImplementation(async (args: { query: Record<string, unknown> }) => {
        if (args.query["_id"]) {
          return [
            makeChangeEvent({
              id: CHANGE_ID,
              time: DEPLOY_TIME,
              attributes: {
                [ChangeEventAttribute.CommitSha]: CURRENT_SHA,
                [ChangeEventAttribute.RepositoryUrl]:
                  "https://gitlab.example.com/acme/checkout",
                [ChangeEventAttribute.Environment]: "production",
              },
            }),
          ];
        }
        return [
          makeChangeEvent({
            id: "7a1e7c20-0000-4000-8000-000000000099",
            time: new Date("2026-10-20T08:00:00.000Z"),
            attributes: {
              [ChangeEventAttribute.CommitSha]: PREVIOUS_SHA,
              [ChangeEventAttribute.RepositoryUrl]:
                "https://gitlab.example.com/acme/checkout",
              [ChangeEventAttribute.Environment]: "production",
            },
          }),
        ];
      });

    const gitLabReader: CodeHostCommitReader = makeCommitReader({
      provider: CodeRepositoryType.GitLab,
      pullRequestTerm: "merge request",
      compare: jest.fn(async () => {
        throw new Error("404 base commit force-pushed away");
      }),
    });
    jest
      .spyOn(CodeHostCommits, "openForRepository")
      .mockResolvedValue(gitLabReader);

    const gitLabHost: PolledReviewHost = {
      ...makeReviewHost({
        provider: CodeRepositoryType.GitLab,
        pullRequestTerm: "merge request",
      }),
      listUpdatedPullRequests: jest.fn() as never,
      getAuthorWriteAccess: jest.fn() as never,
      isOwnPullRequest: jest.fn(() => {
        return false;
      }),
    };
    jest
      .spyOn(ProductionReviewHosts, "openPolled")
      .mockResolvedValue(gitLabHost);
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "No K8s.",
    });

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject(),
      });

    expect(gitLabReader.getCommit).toHaveBeenCalledWith(CURRENT_SHA);
    expect(
      result.response?.offendingPullRequests.map(
        (pr: DeployRegressionOffendingPullRequest): number => {
          return pr.number;
        },
      ),
    ).toEqual([412]);
    expect(gitLabHost.writeComment).toHaveBeenCalledTimes(1);
    const body: string = (
      (gitLabHost.writeComment as jest.Mock).mock.calls[0]![0] as {
        body: string;
      }
    ).body;
    expect(body).toContain("merge request");
  });

  test("merges commitSha and repositoryUrl from paired sibling ChangeEvent within grouping window", async () => {
    const siblingEventId: string = "7a1e7c20-0000-4000-8000-000000000088";
    let callCount: number = 0;

    jest
      .spyOn(ChangeEventService, "findBy")
      .mockImplementation(async (args: { query: Record<string, unknown> }) => {
        callCount++;

        if (args.query["_id"]) {
          // Primary event: OTel service.version only (no commitSha/repositoryUrl)
          return [
            makeChangeEvent({
              id: CHANGE_ID,
              time: DEPLOY_TIME,
              attributes: {
                [ChangeEventAttribute.ServiceVersion]: "2.4.0",
              },
            }),
          ];
        }

        if (callCount === 2) {
          // Sibling window query (InBetween): CI/CD event carrying commit + repo + explicit PR
          return [
            makeChangeEvent({
              id: siblingEventId,
              time: new Date(DEPLOY_TIME.getTime() - 15 * 1000),
              attributes: {
                [ChangeEventAttribute.CommitSha]: CURRENT_SHA,
                [ChangeEventAttribute.RepositoryUrl]:
                  "https://github.com/acme/checkout",
                [ChangeEventAttribute.PullRequest]: "#415",
              },
            }),
          ];
        }

        // Previous deploy lookup
        return [
          makeChangeEvent({
            id: "7a1e7c20-0000-4000-8000-000000000099",
            time: new Date("2026-10-20T08:00:00.000Z"),
            attributes: {
              [ChangeEventAttribute.CommitSha]: PREVIOUS_SHA,
              [ChangeEventAttribute.RepositoryUrl]:
                "https://github.com/acme/checkout",
            },
          }),
        ];
      });

    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([
        makeRepository({ isProductionReviewEnabled: false }),
      ]);
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(makeCommitReader());
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "No K8s.",
    });

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight({}, { commitSha: undefined }),
        project: makeProject(),
      });

    expect(result.response?.commitSha).toBe(CURRENT_SHA);
    expect(result.response?.previousCommitSha).toBe(PREVIOUS_SHA);
    expect(
      result.response?.offendingPullRequests.map(
        (pr: DeployRegressionOffendingPullRequest): number => {
          return pr.number;
        },
      ),
    ).toEqual([412, 410, 415]);
  });

  test("behind compare status (rollback deploy) marks gitRevert NotApplicable, queues no PR, and posts no comments", async () => {
    mockDefaultDeployEvents();
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([makeRepository()]);
    jest.spyOn(CodeHostCommits, "gitHub").mockReturnValue(
      makeCommitReader({
        compare: jest.fn(async (): Promise<CodeHostCommitRange> => {
          return {
            status: "behind",
            totalCommits: 0,
            commits: [],
            files: [],
            commitsTruncated: false,
            filesTruncated: false,
          };
        }),
      }),
    );
    const reviewHost: ProductionReviewHost = makeReviewHost();
    jest.spyOn(ProductionReviewHosts, "gitHub").mockReturnValue(reviewHost);
    jest.spyOn(ChangeRollback, "proposeKubernetesRollback").mockResolvedValue({
      status: "NotKubernetesRollout",
      refusal: "No K8s.",
    });
    const startAutoSpy: SpyInstance<typeof CodeTaskRuns.startForOneUptime> =
      jest.spyOn(CodeTaskRuns, "startForOneUptime");

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject({ enableInsightFixTasks: true }),
      });

    expect(result.response?.compareStatus).toBe("behind");
    expect(result.response?.offendingPullRequests).toEqual([]);
    expect(result.response?.gitRevert?.status).toBe("NotApplicable");
    expect(startAutoSpy).not.toHaveBeenCalled();
    expect(reviewHost.writeComment).not.toHaveBeenCalled();
  });

  test("never throws even when a downstream service throws unexpectedly", async () => {
    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockRejectedValue(new Error("Postgres down"));
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([]);

    const result: DeployRegressionResponseResult =
      await DeployRegressionResponder.respond({
        insight: makeInsight(),
        project: makeProject(),
      });

    expect(result).toEqual({});
  });
});

describe("DeployRegressionResponder.createRevertPullRequestForInsight (one-click)", () => {
  const userProps: DatabaseCommonInteractionProps = {
    userId: USER_ID,
    tenantId: PROJECT_ID,
  };

  beforeEach(() => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest
      .spyOn(TelemetryAiFix, "findActiveTaskIdForInsight")
      .mockResolvedValue(null);
    // The task already asked is read as its own page reads it: none hidden.
    jest
      .spyOn(CodeTaskThread, "findTasksHiddenFrom")
      .mockResolvedValue(new Set<string>());
    jest.spyOn(AIInsightService, "updateOneById").mockResolvedValue(1);
    jest.spyOn(AIInsightService, "updateOneBy").mockResolvedValue(1);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("happy path enforces repo access + CodeTaskGate, starts user-attributed CodeTask run, and updates insight", async () => {
    const repo: CodeRepository = makeRepository();
    const insight: AIInsight = makeInsight(
      {},
      {
        response: {
          respondedAt: NOW.toISOString(),
          commitSha: CURRENT_SHA,
          previousCommitSha: PREVIOUS_SHA,
          codeRepositoryId: REPO_ID.toString(),
          repositoryFullName: "acme/checkout",
          offendingPullRequests: [{ number: 412, commitShas: [CURRENT_SHA] }],
          commentedPullRequests: [],
          gitRevert: {
            status: "Available",
            codeRepositoryId: REPO_ID.toString(),
            repositoryFullName: "acme/checkout",
            revertCommitShas: [CURRENT_SHA],
            pullRequestNumbers: [412],
            requestMessage: `Revert commit ${CURRENT_SHA}`,
          },
        },
      },
    );

    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(insight);
    jest.spyOn(CodeTaskAccess, "getReadableRepository").mockResolvedValue(repo);
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);
    jest.spyOn(CodeTaskGate, "assertCanStart").mockResolvedValue(undefined);

    const createdRun: AIRun = new AIRun();
    createdRun.id = RUN_ID;
    const startSpy: SpyInstance<typeof CodeTaskRuns.start> = jest
      .spyOn(CodeTaskRuns, "start")
      .mockResolvedValue(createdRun);

    const result: DeployRegressionRevertTriggerResult =
      await DeployRegressionResponder.createRevertPullRequestForInsight({
        projectId: PROJECT_ID,
        insightId: INSIGHT_ID,
        userId: USER_ID,
        props: userProps,
      });

    expect(result).toEqual({ aiRunId: RUN_ID, alreadyExisted: false });
    expect(startSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        userId: USER_ID,
        repository: repo,
        triggeredByAiInsightId: INSIGHT_ID,
      }),
    );
    expect(AIInsightService.updateOneBy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: {
          _id: INSIGHT_ID.toString(),
          status: AIInsightStatus.ActionRequired,
        },
        data: {
          status: AIInsightStatus.FixOpened,
          fixAiRunId: RUN_ID,
        },
      }),
    );
  });

  test("idempotent dedupe returns existing fixAiRunId without starting a duplicate run", async () => {
    const insight: AIInsight = makeInsight({ fixAiRunId: RUN_ID });
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(insight);
    const startSpy: SpyInstance<typeof CodeTaskRuns.start> = jest.spyOn(
      CodeTaskRuns,
      "start",
    );

    const result: DeployRegressionRevertTriggerResult =
      await DeployRegressionResponder.createRevertPullRequestForInsight({
        projectId: PROJECT_ID,
        insightId: INSIGHT_ID,
        userId: USER_ID,
        props: userProps,
      });

    expect(result).toEqual({ aiRunId: RUN_ID, alreadyExisted: true });
    expect(startSpy).not.toHaveBeenCalled();
  });

  test("a revert task on its way is answered as the person's task page reads it: its id, or, hidden from them, nothing of it", async () => {
    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(makeInsight());
    jest
      .spyOn(TelemetryAiFix, "findActiveTaskIdForInsight")
      .mockResolvedValue(RUN_ID.toString());
    const hiddenSpy: SpyInstance<typeof CodeTaskThread.findTasksHiddenFrom> =
      jest
        .spyOn(CodeTaskThread, "findTasksHiddenFrom")
        .mockResolvedValue(new Set<string>());
    const startSpy: SpyInstance<typeof CodeTaskRuns.start> = jest.spyOn(
      CodeTaskRuns,
      "start",
    );

    await expect(
      DeployRegressionResponder.createRevertPullRequestForInsight({
        projectId: PROJECT_ID,
        insightId: INSIGHT_ID,
        userId: USER_ID,
        props: userProps,
      }),
    ).resolves.toEqual({ aiRunId: RUN_ID, alreadyExisted: true });
    expect(hiddenSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      taskIds: [RUN_ID.toString()],
      reader: userProps,
    });

    // A reply carried a private incident into it, which this person does not see.
    hiddenSpy.mockResolvedValue(
      new Set<string>([RUN_ID.toString().toLowerCase()]),
    );

    await expect(
      DeployRegressionResponder.createRevertPullRequestForInsight({
        projectId: PROJECT_ID,
        insightId: INSIGHT_ID,
        userId: USER_ID,
        props: userProps,
      }),
    ).rejects.toThrow(
      "A Git revert pull request was already asked for this deploy regression.",
    );
    expect(startSpy).not.toHaveBeenCalled();
  });

  test("propagates CodeTaskGate permission refusal without starting a run", async () => {
    const repo: CodeRepository = makeRepository();
    const insight: AIInsight = makeInsight(
      {},
      {
        response: {
          respondedAt: NOW.toISOString(),
          commitSha: CURRENT_SHA,
          codeRepositoryId: REPO_ID.toString(),
          offendingPullRequests: [],
          commentedPullRequests: [],
        },
      },
    );

    jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(insight);
    jest.spyOn(CodeTaskAccess, "getReadableRepository").mockResolvedValue(repo);
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(false);
    jest
      .spyOn(CodeTaskGate, "assertCanStart")
      .mockRejectedValue(new NotAuthorizedException("Edit access required."));
    const startSpy: SpyInstance<typeof CodeTaskRuns.start> = jest.spyOn(
      CodeTaskRuns,
      "start",
    );

    await expect(
      DeployRegressionResponder.createRevertPullRequestForInsight({
        projectId: PROJECT_ID,
        insightId: INSIGHT_ID,
        userId: USER_ID,
        props: userProps,
      }),
    ).rejects.toThrow(NotAuthorizedException);
    expect(startSpy).not.toHaveBeenCalled();
  });

  test("rejects non-DeployRegression insights and invalid codeRepositoryId", async () => {
    await expect(
      DeployRegressionResponder.createRevertPullRequestForInsight({
        projectId: PROJECT_ID,
        insightId: INSIGHT_ID,
        userId: USER_ID,
        props: userProps,
        codeRepositoryId: "not-a-uuid",
      }),
    ).rejects.toThrow(BadDataException);

    const exceptionInsight: AIInsight = makeInsight({
      insightType: AIInsightType.NewException,
    });
    jest
      .spyOn(AIInsightService, "findOneBy")
      .mockResolvedValue(exceptionInsight);

    await expect(
      DeployRegressionResponder.createRevertPullRequestForInsight({
        projectId: PROJECT_ID,
        insightId: INSIGHT_ID,
        userId: USER_ID,
        props: userProps,
      }),
    ).rejects.toThrow(BadDataException);
  });
});
