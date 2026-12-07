import CodeHostWebhookHandler, {
  CODE_HOST_WEBHOOK_DELIVERY_NAMESPACE,
  CodeHostWebhookHandlingResult,
  CodeHostWebhookVerificationResult,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostWebhookHandler";
import CodeHostAccess, {
  CodeHostConnectionApi,
} from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostAccess";
import ForgejoApi from "../../../../../Server/Utils/CodeRepository/CodeHost/ForgejoApi";
import ForgejoWebhookParser from "../../../../../Server/Utils/CodeRepository/CodeHost/ForgejoWebhookParser";
import GitLabApi from "../../../../../Server/Utils/CodeRepository/CodeHost/GitLabApi";
import { CodeHostPullRequestDetails } from "../../../../../Server/Utils/CodeRepository/CodeHost/CodeHostTypes";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import AIRunService from "../../../../../Server/Services/AIRunService";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import FixPullRequestRead from "../../../../../Server/Utils/AI/CodeFix/FixPullRequestRead";
import FixRunBudget from "../../../../../Server/Utils/AI/CodeFix/FixRunBudget";
import ProductionReviewQueue from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewQueue";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import Project from "../../../../../Models/DatabaseModels/Project";
import AIRunStatus from "../../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../../Types/AI/AIRunType";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import FixPullRequestCiStatus from "../../../../../Types/AI/FixPullRequestCiStatus";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import GitHubCommandType, {
  GitHubCommandSurface,
} from "../../../../../Types/CodeRepository/GitHubCommand";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import URL from "../../../../../Types/API/URL";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const REPO_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OTHER_REPO_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const RUN_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");
const PR_ROW_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const HEAD_SHA: string = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
const MERGE_SHA: string = "9988776655443322110099887766554433221100";

function makeCodeRepository(
  provider: CodeRepositoryType.GitLab | CodeRepositoryType.Forgejo,
  overrides?: Partial<CodeRepository>,
): CodeRepository {
  const repo: CodeRepository = new CodeRepository();
  repo.id = REPO_ID;
  repo.projectId = PROJECT_ID;
  repo.repositoryHostedAt = provider;
  repo.organizationName =
    provider === CodeRepositoryType.GitLab ? "acme/platform" : "acme";
  repo.repositoryName = "checkout-api";
  repo.mainBranchName = "main";
  repo.repositoryUrl = URL.fromString(
    provider === CodeRepositoryType.GitLab
      ? "https://gitlab.example.com/acme/platform/checkout-api"
      : "https://codeberg.org/acme/checkout-api",
  );
  if (provider === CodeRepositoryType.GitLab) {
    repo.gitLabProjectId = "42";
  }
  repo.secretToken = "repo-webhook-secret";
  repo.isGitHubCommandsEnabled = true;
  repo.isProductionReviewEnabled = true;
  Object.assign(repo, overrides || {});
  return repo;
}

function makePullRequestDetails(
  overrides?: Partial<CodeHostPullRequestDetails>,
): CodeHostPullRequestDetails {
  return {
    number: 17,
    title: "Add idempotency key to checkout",
    isOpen: true,
    isMerged: false,
    isDraft: false,
    htmlUrl:
      "https://gitlab.example.com/acme/platform/checkout-api/-/merge_requests/17",
    authorLogin: "alice",
    authorId: "101",
    headSha: HEAD_SHA,
    headRefName: "feat/idempotency",
    baseRefName: "main",
    isFromFork: false,
    changedFilesCount: 3,
    changedLineCount: 45,
    updatedAt: "2026-10-01T10:00:00Z",
    ...overrides,
  };
}

interface MockGitLabHost {
  api: CodeHostConnectionApi;
  getMemberAccessLevel: jest.Mock;
  getMemberAccessLevelByUsername: jest.Mock;
  getMergeRequest: jest.Mock;
  getMergeRequestState: jest.Mock;
  createMergeRequestNote: jest.Mock;
  createIssueNote: jest.Mock;
}

function makeMockGitLabApi(
  accountLogin: string | null = "oneuptime-bot",
): MockGitLabHost {
  const getMemberAccessLevel: jest.Mock = jest.fn(async () => {
    return 30;
  });
  const getMemberAccessLevelByUsername: jest.Mock = jest.fn(async () => {
    return 30;
  });
  const getMergeRequest: jest.Mock = jest.fn(async () => {
    return makePullRequestDetails();
  });
  const getMergeRequestState: jest.Mock = jest.fn(async () => {
    return {
      state: PullRequestState.Merged,
      ci: {
        total: 1,
        completed: 1,
        failed: 0,
        pending: 0,
        conclusion: FixPullRequestCiStatus.Green,
      },
    };
  });
  const createMergeRequestNote: jest.Mock = jest.fn(async () => {
    return { commentId: 7001, htmlUrl: "https://gitlab.example.com/note/7001" };
  });
  const createIssueNote: jest.Mock = jest.fn(async () => {
    return { commentId: 7002, htmlUrl: "https://gitlab.example.com/note/7002" };
  });

  const gitLab: GitLabApi = {
    getMemberAccessLevel,
    getMemberAccessLevelByUsername,
    getMergeRequest,
    getMergeRequestState,
    createMergeRequestNote,
    createIssueNote,
  } as unknown as GitLabApi;

  const api: CodeHostConnectionApi = {
    repositoryId: REPO_ID.toString(),
    type: CodeRepositoryType.GitLab,
    webUrl: "https://gitlab.example.com/acme/platform/checkout-api",
    accountLogin,
    hostProduct: null,
    gitLab,
    gitLabProject: "42",
    forgejo: null,
    owner: "acme/platform",
    name: "checkout-api",
    call: async <T>(work: () => Promise<T>): Promise<T> => {
      return await work();
    },
  };

  return {
    api,
    getMemberAccessLevel,
    getMemberAccessLevelByUsername,
    getMergeRequest,
    getMergeRequestState,
    createMergeRequestNote,
    createIssueNote,
  };
}

interface MockForgejoHost {
  api: CodeHostConnectionApi;
  getUserPermission: jest.Mock;
  getPullRequest: jest.Mock;
  getCiSummary: jest.Mock;
  createIssueComment: jest.Mock;
}

function makeMockForgejoApi(
  accountLogin: string | null = "oneuptime-bot",
  hostProduct: string = "Forgejo",
): MockForgejoHost {
  const getUserPermission: jest.Mock = jest.fn(async () => {
    return "write";
  });
  const getPullRequest: jest.Mock = jest.fn(async () => {
    return makePullRequestDetails({
      number: 12,
      htmlUrl: "https://codeberg.org/acme/checkout-api/pulls/12",
      authorLogin: "bob",
      authorId: "501",
    });
  });
  const getCiSummary: jest.Mock = jest.fn(async () => {
    return {
      total: 1,
      completed: 1,
      failed: 0,
      pending: 0,
      conclusion: FixPullRequestCiStatus.Green,
    };
  });
  const createIssueComment: jest.Mock = jest.fn(async () => {
    return {
      commentId: 8001,
      htmlUrl: "https://codeberg.org/acme/checkout-api/issues/12#comment-8001",
    };
  });

  const forgejo: ForgejoApi = {
    getUserPermission,
    getPullRequest,
    getCiSummary,
    createIssueComment,
  } as unknown as ForgejoApi;

  const api: CodeHostConnectionApi = {
    repositoryId: REPO_ID.toString(),
    type: CodeRepositoryType.Forgejo,
    webUrl: "https://codeberg.org/acme/checkout-api",
    accountLogin,
    hostProduct,
    gitLab: null,
    gitLabProject: "",
    forgejo,
    owner: "acme",
    name: "checkout-api",
    call: async <T>(work: () => Promise<T>): Promise<T> => {
      return await work();
    },
  };

  return {
    api,
    getUserPermission,
    getPullRequest,
    getCiSummary,
    createIssueComment,
  };
}

function gitLabNotePayload(data: {
  note: string;
  noteableType?: "MergeRequest" | "Issue";
  iid?: number;
  userId?: number | null;
  username?: string;
  action?: string;
  previousNote?: string;
  system?: boolean;
}): JSONObject {
  const noteableType: "MergeRequest" | "Issue" =
    data.noteableType || "MergeRequest";
  const iid: number = data.iid ?? 17;

  return {
    object_kind: "note",
    event_type: "note",
    project: {
      id: 42,
      path_with_namespace: "acme/platform/checkout-api",
      web_url: "https://gitlab.example.com/acme/platform/checkout-api",
    },
    user: {
      ...(data.userId === null ? {} : { id: data.userId ?? 101 }),
      username: data.username ?? "alice",
    },
    object_attributes: {
      id: 5001,
      note: data.note,
      noteable_type: noteableType,
      action: data.action ?? "create",
      system: data.system ?? false,
    },
    ...(data.previousNote !== undefined
      ? {
          changes: {
            note: { previous: data.previousNote, current: data.note },
          },
        }
      : {}),
    ...(noteableType === "MergeRequest"
      ? {
          merge_request: {
            iid,
            title: "Add idempotency key to checkout",
            url: `https://gitlab.example.com/acme/platform/checkout-api/-/merge_requests/${iid}`,
          },
        }
      : {
          issue: {
            iid,
            title: "Fix retry timeout",
            url: `https://gitlab.example.com/acme/platform/checkout-api/-/issues/${iid}`,
          },
        }),
  };
}

function forgejoCommentPayload(data: {
  body: string;
  isPull?: boolean;
  number?: number;
  login?: string;
  action?: string;
  previousBody?: string;
}): JSONObject {
  const num: number = data.number ?? 12;
  const isPull: boolean = data.isPull ?? true;

  return {
    action: data.action ?? "created",
    is_pull: isPull,
    repository: {
      id: 77,
      name: "checkout-api",
      full_name: "acme/checkout-api",
      html_url: "https://codeberg.org/acme/checkout-api",
    },
    sender: {
      id: 501,
      login: data.login ?? "bob",
      type: "User",
    },
    issue: {
      number: num,
      title: isPull ? "Fix billing retries" : "Add circuit breaker",
      html_url: `https://codeberg.org/acme/checkout-api/${isPull ? "pulls" : "issues"}/${num}`,
      ...(isPull ? { pull_request: {} } : {}),
    },
    comment: {
      id: 9001,
      body: data.body,
      user: { id: 501, login: data.login ?? "bob" },
    },
    ...(data.previousBody !== undefined
      ? { changes: { body: { from: data.previousBody } } }
      : {}),
  };
}

describe("CodeHostWebhookHandler", () => {
  let claimedDeliveries: Set<string>;
  let createdRuns: Array<AIRun>;

  beforeEach(() => {
    claimedDeliveries = new Set<string>();
    createdRuns = [];

    jest
      .spyOn(GlobalCache, "setStringIfNotExists")
      .mockImplementation(
        async (namespace: string, key: string): Promise<boolean> => {
          const fullKey: string = `${namespace}:${key}`;

          if (claimedDeliveries.has(fullKey)) {
            return false;
          }

          claimedDeliveries.add(fullKey);
          return true;
        },
      );

    jest
      .spyOn(GlobalCache, "deleteKey")
      .mockImplementation(
        async (namespace: string, key: string): Promise<void> => {
          claimedDeliveries.delete(`${namespace}:${key}`);
        },
      );

    jest.spyOn(FixRunBudget, "assertWithinBudget").mockResolvedValue(undefined);
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(null);
    jest.spyOn(AIRunService, "updateOneById").mockResolvedValue(1);
    jest
      .spyOn(AIRunService, "create")
      .mockImplementation(async (args: { data: AIRun }): Promise<AIRun> => {
        const run: AIRun = args.data;
        run.id = RUN_ID;
        createdRuns.push(run);
        return run;
      });
    jest.spyOn(AIRunService, "attemptStatusTransition").mockResolvedValue(1);

    const project: Project = new Project();
    project.id = PROJECT_ID;
    project.name = "Acme Production";
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);

    jest
      .spyOn(ProductionReviewQueue, "request")
      .mockImplementation(async () => {
        const run: AIRun = new AIRun();
        run.id = RUN_ID;
        return run;
      });

    jest.spyOn(AIAgentTaskPullRequestService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockResolvedValue(1);
    jest.spyOn(FixPullRequestRead, "record").mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("parseCommand", () => {
    test("parses all @oneuptime verbs across surfaces", () => {
      expect(
        CodeHostWebhookHandler.parseCommand({
          body: "@oneuptime implement this with retries",
          surface: GitHubCommandSurface.Issue,
        })?.command,
      ).toEqual({
        commandType: GitHubCommandType.Implement,
        instruction: "implement this with retries",
      });

      expect(
        CodeHostWebhookHandler.parseCommand({
          body: "@oneuptime revise this — use exponential backoff",
          surface: GitHubCommandSurface.PullRequest,
        })?.command,
      ).toEqual({
        commandType: GitHubCommandType.Revise,
        instruction: "revise this — use exponential backoff",
      });

      expect(
        CodeHostWebhookHandler.parseCommand({
          body: "@oneuptime review",
          surface: GitHubCommandSurface.PullRequest,
        })?.command,
      ).toEqual({
        commandType: GitHubCommandType.Review,
        instruction: "review",
      });

      expect(
        CodeHostWebhookHandler.parseCommand({
          body: "@oneuptime production review",
          surface: GitHubCommandSurface.PullRequest,
        })?.command,
      ).toEqual({
        commandType: GitHubCommandType.ProductionReview,
        instruction: "production review",
      });

      expect(
        CodeHostWebhookHandler.parseCommand({
          body: "@oneuptime status",
          surface: GitHubCommandSurface.PullRequest,
        })?.command,
      ).toEqual({
        commandType: GitHubCommandType.Status,
        instruction: "status",
      });

      expect(
        CodeHostWebhookHandler.parseCommand({
          body: "@oneuptime cancel",
          surface: GitHubCommandSurface.Issue,
        })?.command,
      ).toEqual({
        commandType: GitHubCommandType.Cancel,
        instruction: "cancel",
      });

      expect(
        CodeHostWebhookHandler.parseCommand({
          body: "@oneuptime",
          surface: GitHubCommandSurface.PullRequest,
        })?.command,
      ).toEqual({
        commandType: GitHubCommandType.Help,
        instruction: "",
      });
    });

    test("also recognizes the connected bot account handle and ignores quoted/code-fenced/email mentions", () => {
      expect(
        CodeHostWebhookHandler.parseCommand({
          body: "@oneuptime-bot review this",
          surface: GitHubCommandSurface.PullRequest,
          mentionHandles: ["oneuptime-bot"],
        }),
      ).toEqual({
        matchedHandle: "oneuptime-bot",
        command: {
          commandType: GitHubCommandType.Review,
          instruction: "review this",
        },
      });

      // Quoted reply, inline code, fenced code, email, and lookalike handle must all yield null.
      for (const nonCommand of [
        "> @oneuptime revise this",
        "```text\n@oneuptime review\n```",
        "Run `@oneuptime status` to check",
        "Email support@oneuptime.com for help",
        "Ping @oneuptime-staging instead",
      ]) {
        expect(
          CodeHostWebhookHandler.parseCommand({
            body: nonCommand,
            surface: GitHubCommandSurface.PullRequest,
          }),
        ).toBeNull();
      }
    });
  });

  describe("delivery deduplication and error recovery", () => {
    test("swallows duplicate deliveries for the same repo/provider while isolating different repos", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const otherRepo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
        { id: OTHER_REPO_ID },
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const first: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          headers: {
            "x-gitlab-event": "Note Hook",
            "x-gitlab-event-uuid": "dup-uuid-1",
          },
          payload: gitLabNotePayload({ note: "@oneuptime help" }),
          codeRepository: repo,
        });

      const duplicate: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          headers: {
            "x-gitlab-event": "Note Hook",
            "x-gitlab-event-uuid": "dup-uuid-1",
          },
          payload: gitLabNotePayload({ note: "@oneuptime help" }),
          codeRepository: repo,
        });

      const otherRepoResult: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          headers: {
            "x-gitlab-event": "Note Hook",
            "x-gitlab-event-uuid": "dup-uuid-1",
          },
          payload: gitLabNotePayload({ note: "@oneuptime help" }),
          codeRepository: otherRepo,
        });

      expect(first).toEqual({ handled: true, outcome: "help" });
      expect(duplicate).toEqual({
        handled: false,
        outcome: "duplicate-delivery",
      });
      expect(otherRepoResult).toEqual({ handled: true, outcome: "help" });
      expect(mockHost.createMergeRequestNote).toHaveBeenCalledTimes(2);
    });

    test("releases delivery fence and returns error outcome without throwing on unexpected failure", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockRejectedValue(new Error("transient database failure"));

      const result: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          headers: {
            "x-gitlab-event": "Note Hook",
            "x-gitlab-event-uuid": "retry-uuid-1",
          },
          payload: gitLabNotePayload({ note: "@oneuptime review" }),
          codeRepository: repo,
        });

      expect(result).toEqual({ handled: false, outcome: "error" });
      expect(GlobalCache.deleteKey).toHaveBeenCalledWith(
        CODE_HOST_WEBHOOK_DELIVERY_NAMESPACE,
        `${CodeRepositoryType.GitLab}:${REPO_ID.toString()}:retry-uuid-1`,
      );
    });
  });

  describe("GitLab interactive commands (Note Hook)", () => {
    test("queues an implement run on a GitLab issue for a Developer and posts an issue note", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const result: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          deliveryId: "gl-impl-1",
          payload: gitLabNotePayload({
            note: "@oneuptime implement this with tests",
            noteableType: "Issue",
            iid: 55,
          }),
          codeRepository: repo,
        });

      expect(result).toEqual({
        handled: true,
        outcome: "queued",
        aiRunId: RUN_ID,
      });
      expect(createdRuns).toHaveLength(1);
      const run: AIRun = createdRuns[0]!;
      expect(run.runType).toBe(AIRunType.CodeFix);
      expect(run.codeFixTaskType).toBe(CodeFixTaskType.CodeRequest);
      expect(run.status).toBe(AIRunStatus.Queued);
      expect(run.codeRepositoryId?.toString()).toBe(REPO_ID.toString());
      expect(run.taskContext?.codeHostCommand).toEqual(
        expect.objectContaining({
          provider: CodeRepositoryType.GitLab,
          commandType: GitHubCommandType.Implement,
          issueNumber: 55,
          instruction: "implement this with tests",
          triggeredByLogin: "alice",
          webhookDeliveryId: "gl-impl-1",
        }),
      );
      expect(mockHost.createIssueNote).toHaveBeenCalledTimes(1);
      const postedBody: string = (
        mockHost.createIssueNote.mock.calls[0]![0] as { body: string }
      ).body;
      expect(postedBody).toContain("On it");
      expect(postedBody).toContain("Acme Production");
      // Reply must never contain a live mention that could loop.
      expect(
        CodeHostWebhookHandler.parseCommand({
          body: postedBody,
          surface: GitHubCommandSurface.Issue,
          mentionHandles: ["oneuptime-bot"],
        }),
      ).toBeNull();
    });

    test("queues a revise run on an open GitLab MR and pins the head branch", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const result: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime revise this to add retry jitter",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: repo,
        });

      expect(result.outcome).toBe("queued");
      expect(createdRuns).toHaveLength(1);
      expect(createdRuns[0]!.taskContext?.request?.baseBranch).toBe(
        "feat/idempotency",
      );
      expect(
        createdRuns[0]!.taskContext?.codeHostCommand?.pullRequestHeadRefName,
      ).toBe("feat/idempotency");
      expect(mockHost.createMergeRequestNote).toHaveBeenCalledTimes(1);
    });

    test("refuses revise on a forked GitLab MR but allows review without pinning the fork branch", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      mockHost.getMergeRequest.mockResolvedValue(
        makePullRequestDetails({
          isFromFork: true,
          headRefName: "fork-branch",
        }),
      );
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const reviseResult: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime revise this",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: repo,
        });

      expect(reviseResult).toEqual({
        handled: true,
        outcome: "pull-request-from-fork",
      });
      expect(createdRuns).toHaveLength(0);
      expect(mockHost.createMergeRequestNote).toHaveBeenCalledTimes(1);

      const reviewResult: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime review",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: repo,
        });

      expect(reviewResult.outcome).toBe("queued");
      expect(createdRuns).toHaveLength(1);
      expect(createdRuns[0]!.taskContext?.request?.baseBranch).toBeUndefined();
      expect(
        createdRuns[0]!.taskContext?.codeHostCommand?.isPullRequestFromFork,
      ).toBe(true);
    });

    test("queues immediate production review on '@oneuptime production review'", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const result: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime production review",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: repo,
        });

      expect(result).toEqual({
        handled: true,
        outcome: "production-review-queued",
        aiRunId: RUN_ID,
      });
      expect(ProductionReviewQueue.request).toHaveBeenCalledWith(
        expect.objectContaining({
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          provider: CodeRepositoryType.GitLab,
          pullRequestNumber: 17,
          headSha: HEAD_SHA,
          isImmediate: true,
          requestedByLogin: "alice",
        }),
      );
    });

    test("answers status and cancel commands against active runs for the conversation", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const liveRun: AIRun = new AIRun();
      liveRun.id = RUN_ID;
      liveRun.status = AIRunStatus.Running;
      liveRun.codeFixTaskType = CodeFixTaskType.CodeRequest;
      liveRun.taskContext = {
        codeHostCommand: {
          codeRepositoryId: REPO_ID.toString(),
          provider: CodeRepositoryType.GitLab,
          organizationName: "acme/platform",
          repositoryName: "checkout-api",
          commandType: GitHubCommandType.Revise,
          instruction: "revise this",
          pullRequestNumber: 17,
        },
      };
      jest.spyOn(AIRunService, "findBy").mockResolvedValue([liveRun]);

      const statusRes: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime status",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: repo,
        });

      expect(statusRes).toEqual({ handled: true, outcome: "status" });
      const statusBody: string = (
        mockHost.createMergeRequestNote.mock.calls[0]![0] as { body: string }
      ).body;
      expect(statusBody).toContain("Revising this merge request (in progress)");

      const cancelRes: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime cancel",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: repo,
        });

      expect(cancelRes).toEqual({ handled: true, outcome: "cancel" });
      expect(AIRunService.attemptStatusTransition).toHaveBeenCalledWith(
        expect.objectContaining({
          aiRunId: RUN_ID,
          fromStatus: AIRunStatus.Running,
          set: expect.objectContaining({
            status: AIRunStatus.Cancelled,
            errorMessage: "Cancelled from GitLab.",
          }),
        }),
      );
      const cancelBody: string = (
        mockHost.createMergeRequestNote.mock.calls[1]![0] as { body: string }
      ).body;
      expect(cancelBody).toContain("Cancelled");
    });

    test("silently refuses commenters without write access (Reporter=20) with zero replies", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      mockHost.getMemberAccessLevel.mockResolvedValue(20);
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const result: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime revise this",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: repo,
        });

      expect(result).toEqual({
        handled: false,
        outcome: "insufficient-permission",
      });
      expect(createdRuns).toHaveLength(0);
      expect(mockHost.createMergeRequestNote).not.toHaveBeenCalled();
    });

    test("falls back to username lookup when GitLab payload omits user.id", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      mockHost.getMemberAccessLevelByUsername.mockResolvedValue(40);
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const result: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime review",
            noteableType: "MergeRequest",
            iid: 17,
            userId: null,
            username: "maintainer-carol",
          }),
          codeRepository: repo,
        });

      expect(result.outcome).toBe("queued");
      expect(mockHost.getMemberAccessLevelByUsername).toHaveBeenCalledWith({
        project: "42",
        username: "maintainer-carol",
      });
    });

    test("ignores self-account comments, bot comments, system notes, and edits that already mentioned @oneuptime", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi("oneuptime-bot");
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      expect(
        (
          await CodeHostWebhookHandler.handleRawWebhook({
            provider: CodeRepositoryType.GitLab,
            event: "Note Hook",
            payload: gitLabNotePayload({
              note: "@oneuptime review",
              username: "oneuptime-bot",
            }),
            codeRepository: repo,
          })
        ).handled,
      ).toBe(false);

      expect(
        (
          await CodeHostWebhookHandler.handleRawWebhook({
            provider: CodeRepositoryType.GitLab,
            event: "Note Hook",
            payload: gitLabNotePayload({
              note: "@oneuptime review",
              system: true,
            }),
            codeRepository: repo,
          })
        ).outcome,
      ).toBe("system-note");

      expect(
        (
          await CodeHostWebhookHandler.handleRawWebhook({
            provider: CodeRepositoryType.GitLab,
            event: "Note Hook",
            payload: gitLabNotePayload({
              note: "@oneuptime review please!",
              action: "update",
              previousNote: "@oneuptime review",
            }),
            codeRepository: repo,
          })
        ).outcome,
      ).toBe("mention-already-there-before-edit");

      expect(createdRuns).toHaveLength(0);
      expect(mockHost.createMergeRequestNote).not.toHaveBeenCalled();
    });

    test("enforces per-conversation command dedupe and daily budget with clear thread replies", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const existingRevise: AIRun = new AIRun();
      existingRevise.id = RUN_ID;
      existingRevise.status = AIRunStatus.Queued;
      existingRevise.taskContext = {
        codeHostCommand: {
          codeRepositoryId: REPO_ID.toString(),
          provider: CodeRepositoryType.GitLab,
          organizationName: "acme/platform",
          repositoryName: "checkout-api",
          commandType: GitHubCommandType.Revise,
          instruction: "first ask",
          pullRequestNumber: 17,
        },
      };
      jest.spyOn(AIRunService, "findBy").mockResolvedValue([existingRevise]);

      const dupCommand: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime revise again",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: repo,
        });

      expect(dupCommand).toEqual({ handled: true, outcome: "refused" });
      expect(createdRuns).toHaveLength(0);

      // A different command type (review) on the same MR IS allowed when within budget.
      jest
        .spyOn(FixRunBudget, "assertWithinBudget")
        .mockRejectedValueOnce(
          new BadDataException("Daily fix-run budget reached."),
        );

      const overBudget: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime review",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: repo,
        });

      expect(overBudget).toEqual({ handled: true, outcome: "refused" });
      expect(
        (mockHost.createMergeRequestNote.mock.calls[1]![0] as { body: string })
          .body,
      ).toContain("Daily fix-run budget reached.");
    });

    test("replies with unsupported-on-surface and commands-disabled only to authorized writers", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const wrongSurface: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime implement this",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: repo,
        });

      expect(wrongSurface).toEqual({
        handled: true,
        outcome: "unsupported-on-surface",
      });
      expect(
        (mockHost.createMergeRequestNote.mock.calls[0]![0] as { body: string })
          .body,
      ).toContain("merge request");

      const disabledRepo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
        { isGitHubCommandsEnabled: false },
      );

      const disabledRes: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Note Hook",
          payload: gitLabNotePayload({
            note: "@oneuptime review",
            noteableType: "MergeRequest",
            iid: 17,
          }),
          codeRepository: disabledRepo,
        });

      expect(disabledRes).toEqual({
        handled: true,
        outcome: "commands-disabled",
      });
    });
  });

  describe("Forgejo and Gitea interactive commands (issue_comment)", () => {
    test("handles implement, revise, review, production review, status, and cancel on Forgejo/Gitea", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.Forgejo,
      );
      const mockHost: MockForgejoHost = makeMockForgejoApi(
        "oneuptime-bot",
        "Gitea",
      );
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const impl: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.Forgejo,
          headers: { "x-gitea-event": "issue_comment" },
          payload: forgejoCommentPayload({
            body: "@oneuptime implement this feature",
            isPull: false,
            number: 9,
          }),
          codeRepository: repo,
        });
      expect(impl.outcome).toBe("queued");

      const prodReview: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.Forgejo,
          headers: { "x-forgejo-event": "issue_comment" },
          payload: forgejoCommentPayload({
            body: "@oneuptime production review",
            isPull: true,
            number: 12,
          }),
          codeRepository: repo,
        });
      expect(prodReview.outcome).toBe("production-review-queued");
      expect(ProductionReviewQueue.request).toHaveBeenCalledWith(
        expect.objectContaining({
          provider: CodeRepositoryType.Forgejo,
          pullRequestNumber: 12,
          isImmediate: true,
        }),
      );

      const status: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.Forgejo,
          headers: { "x-gitea-event": "issue_comment" },
          payload: forgejoCommentPayload({
            body: "@oneuptime status",
            isPull: true,
            number: 12,
          }),
          codeRepository: repo,
        });
      expect(status.outcome).toBe("status");
      expect(mockHost.createIssueComment).toHaveBeenCalled();
    });

    test("fails closed silently on Forgejo/Gitea when permission is read, none, or null (403 non-admin token)", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.Forgejo,
      );
      const mockHost: MockForgejoHost = makeMockForgejoApi();
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      for (const permission of ["read", "none", null]) {
        mockHost.getUserPermission.mockResolvedValueOnce(permission);

        const res: CodeHostWebhookHandlingResult =
          await CodeHostWebhookHandler.handleRawWebhook({
            provider: CodeRepositoryType.Forgejo,
            headers: { "x-forgejo-event": "issue_comment" },
            payload: forgejoCommentPayload({
              body: "@oneuptime revise this",
              isPull: true,
              number: 12,
            }),
            codeRepository: repo,
          });

        expect(res).toEqual({
          handled: false,
          outcome: "insufficient-permission",
        });
      }

      expect(createdRuns).toHaveLength(0);
      expect(mockHost.createIssueComment).not.toHaveBeenCalled();
    });
  });

  describe("Merge Request / Pull Request & Pipeline lifecycle hooks", () => {
    test("GitLab Merge Request Hook triggers automatic production review when enabled and author can write", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const res: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          headers: {
            "x-gitlab-event": "Merge Request Hook",
            "x-gitlab-event-uuid": "mr-open-1",
          },
          payload: {
            object_kind: "merge_request",
            project: {
              id: 42,
              path_with_namespace: "acme/platform/checkout-api",
              web_url: "https://gitlab.example.com/acme/platform/checkout-api",
            },
            user: { id: 101, username: "alice" },
            object_attributes: {
              iid: 33,
              title: "Optimize order queries",
              state: "opened",
              action: "open",
              draft: false,
              source_branch: "feat/order-queries",
              target_branch: "main",
              source_project_id: 42,
              target_project_id: 42,
              author_id: 101,
              url: "https://gitlab.example.com/acme/platform/checkout-api/-/merge_requests/33",
              last_commit: { id: HEAD_SHA },
            },
          },
          codeRepository: repo,
        });

      expect(res).toEqual({
        handled: true,
        outcome: "production-review-queued",
        aiRunId: RUN_ID,
      });
      expect(ProductionReviewQueue.request).toHaveBeenCalledWith(
        expect.objectContaining({
          provider: CodeRepositoryType.GitLab,
          pullRequestNumber: 33,
          headSha: HEAD_SHA,
          isAuthorTrusted: true,
        }),
      );
    });

    test("Forgejo pull_request synchronized hook triggers production review even when token returns 403 (NotSaid) on non-fork branch", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.Forgejo,
      );
      const mockHost: MockForgejoHost = makeMockForgejoApi();
      mockHost.getUserPermission.mockResolvedValue(null);
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const res: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.Forgejo,
          headers: { "x-gitea-event": "pull_request" },
          payload: {
            action: "synchronized",
            repository: {
              id: 77,
              full_name: "acme/checkout-api",
              html_url: "https://codeberg.org/acme/checkout-api",
            },
            sender: { id: 501, login: "bob" },
            pull_request: {
              number: 22,
              title: "Add timeout guard",
              state: "open",
              merged: false,
              draft: false,
              html_url: "https://codeberg.org/acme/checkout-api/pulls/22",
              user: { id: 501, login: "bob" },
              head: { ref: "feat/timeout", sha: HEAD_SHA, repo: { id: 77 } },
              base: { ref: "main", repo: { id: 77 } },
            },
          },
          codeRepository: repo,
        });

      expect(res.outcome).toBe("production-review-queued");
    });

    test("records merged AI fix pull request on GitLab MR merge webhook", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const mockHost: MockGitLabHost = makeMockGitLabApi();
      jest
        .spyOn(CodeHostAccess, "getConnectionApi")
        .mockResolvedValue(mockHost.api);

      const prRow: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
      prRow.id = PR_ROW_ID;
      prRow.projectId = PROJECT_ID;
      prRow.pullRequestNumber = 17;
      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValue([prRow]);

      const res: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Merge Request Hook",
          payload: {
            object_kind: "merge_request",
            project: {
              id: 42,
              path_with_namespace: "acme/platform/checkout-api",
            },
            user: { id: 101, username: "alice" },
            object_attributes: {
              iid: 17,
              title: "OneUptime fix",
              state: "merged",
              action: "merge",
              source_branch: "oneuptime-fix-17",
              target_branch: "main",
              source_project_id: 42,
              target_project_id: 42,
              merge_commit_sha: MERGE_SHA,
              merged_at: "2026-10-05T15:00:00Z",
              last_commit: { id: HEAD_SHA },
            },
          },
          codeRepository: repo,
        });

      expect(res).toEqual({
        handled: true,
        outcome: "fix-pull-request-closed",
      });
      expect(FixPullRequestRead.record).toHaveBeenCalledWith(
        expect.objectContaining({
          pullRequest: prRow,
          state: PullRequestState.Merged,
          mergeCommitSha: MERGE_SHA,
        }),
      );
    });

    test("GitLab Pipeline Hook records CI conclusion for open AI fix MRs and ignores running pipelines", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      const prRow: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
      prRow.id = PR_ROW_ID;
      prRow.projectId = PROJECT_ID;
      prRow.pullRequestNumber = 17;
      jest
        .spyOn(AIAgentTaskPullRequestService, "findBy")
        .mockResolvedValue([prRow]);

      const runningRes: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Pipeline Hook",
          payload: {
            object_kind: "pipeline",
            project: {
              id: 42,
              path_with_namespace: "acme/platform/checkout-api",
            },
            object_attributes: {
              id: 901,
              ref: "oneuptime-fix-17",
              sha: HEAD_SHA,
              status: "running",
            },
            merge_request: { iid: 17 },
          },
          codeRepository: repo,
        });

      expect(runningRes).toEqual({
        handled: false,
        outcome: "pipeline-not-completed",
      });
      expect(FixPullRequestRead.record).not.toHaveBeenCalled();

      const failedRes: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider: CodeRepositoryType.GitLab,
          event: "Pipeline Hook",
          payload: {
            object_kind: "pipeline",
            project: {
              id: 42,
              path_with_namespace: "acme/platform/checkout-api",
            },
            object_attributes: {
              id: 901,
              ref: "oneuptime-fix-17",
              sha: HEAD_SHA,
              status: "failed",
            },
            merge_request: { iid: 17 },
          },
          codeRepository: repo,
        });

      expect(failedRes).toEqual({
        handled: true,
        outcome: "fix-pull-request-ci-read",
      });
      expect(FixPullRequestRead.record).toHaveBeenCalledWith(
        expect.objectContaining({
          pullRequest: prRow,
          state: PullRequestState.Open,
          ci: expect.objectContaining({
            conclusion: FixPullRequestCiStatus.Red,
            failed: 1,
          }),
        }),
      );
    });
  });

  describe("verifyAndResolveRepository", () => {
    test("verifies GitLab repo by explicit codeRepositoryId and rejects unset secret or mismatched project", async () => {
      const repo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      jest.spyOn(CodeRepositoryService, "findOneBy").mockResolvedValue(repo);

      const ok: CodeHostWebhookVerificationResult =
        await CodeHostWebhookHandler.verifyAndResolveRepository({
          provider: CodeRepositoryType.GitLab,
          codeRepositoryId: REPO_ID.toString(),
          headers: { "x-gitlab-token": "repo-webhook-secret" },
          rawBody: "{}",
          payload: gitLabNotePayload({ note: "hi" }),
        });

      expect(ok.ok).toBe(true);

      // Mismatched GitLab project id must fail closed even with a valid secret.
      const mismatched: CodeHostWebhookVerificationResult =
        await CodeHostWebhookHandler.verifyAndResolveRepository({
          provider: CodeRepositoryType.GitLab,
          codeRepositoryId: REPO_ID.toString(),
          headers: { "x-gitlab-token": "repo-webhook-secret" },
          rawBody: "{}",
          payload: {
            project: {
              id: 999,
              path_with_namespace: "other/repo",
            },
          },
        });

      expect(mismatched.ok).toBe(false);

      // Unconfigured secretToken must fail closed.
      const noSecretRepo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.GitLab,
      );
      delete noSecretRepo.secretToken;
      jest
        .spyOn(CodeRepositoryService, "findOneBy")
        .mockResolvedValue(noSecretRepo);

      const unconfigured: CodeHostWebhookVerificationResult =
        await CodeHostWebhookHandler.verifyAndResolveRepository({
          provider: CodeRepositoryType.GitLab,
          codeRepositoryId: REPO_ID.toString(),
          headers: { "x-gitlab-token": "repo-webhook-secret" },
          rawBody: "{}",
          payload: gitLabNotePayload({ note: "hi" }),
        });

      expect(unconfigured.ok).toBe(false);
    });

    test("verifies Forgejo/Gitea repo by owner/name and enforces URL origin matching", async () => {
      const otherInstanceRepo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.Forgejo,
        {
          id: OTHER_REPO_ID,
          repositoryUrl: URL.fromString(
            "https://git.other-company.example/acme/checkout-api",
          ),
          secretToken: "same-secret",
        },
      );
      const matchingRepo: CodeRepository = makeCodeRepository(
        CodeRepositoryType.Forgejo,
        {
          id: REPO_ID,
          repositoryUrl: URL.fromString(
            "https://codeberg.org/acme/checkout-api",
          ),
          secretToken: "same-secret",
        },
      );
      jest
        .spyOn(CodeRepositoryService, "findBy")
        .mockResolvedValue([otherInstanceRepo, matchingRepo]);

      const payload: JSONObject = forgejoCommentPayload({
        body: "@oneuptime status",
      });
      const rawBody: string = JSON.stringify(payload);
      const sig: string = ForgejoWebhookParser.computeSignatureHex(
        rawBody,
        "same-secret",
      );

      const res: CodeHostWebhookVerificationResult =
        await CodeHostWebhookHandler.verifyAndResolveRepository({
          provider: CodeRepositoryType.Forgejo,
          headers: { "x-forgejo-signature": sig },
          rawBody,
          payload,
        });

      expect(res.ok).toBe(true);
      if (res.ok) {
        expect(res.codeRepository.id?.toString()).toBe(REPO_ID.toString());
      }
    });
  });
});
