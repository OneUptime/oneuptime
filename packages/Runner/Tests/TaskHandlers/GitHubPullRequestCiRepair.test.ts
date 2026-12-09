import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import { CodeHostRunnerInfo } from "Common/Types/CodeRepository/CodeHost";
import CodeRepositoryType from "Common/Types/CodeRepository/CodeRepositoryType";
import ObjectID from "Common/Types/ObjectID";
import {
  CodeAgent,
  CodeAgentFactory,
  CodeAgentResult,
  CodeAgentTask,
} from "../../CodeAgents/Index";
import GitHubPullRequestRevisionTaskHandler from "../../TaskHandlers/GitHubPullRequestRevisionTaskHandler";
import {
  TaskContext,
  TaskResult,
} from "../../TaskHandlers/TaskHandlerInterface";
import BackendAPI, {
  GitHubTaskDetails,
  RepositoryToken,
} from "../../Utils/BackendAPI";
import BuildVerification from "../../Utils/BuildVerification";
import RepositoryManager, {
  CloneResult,
  RepositoryConfig,
} from "../../Utils/RepositoryManager";
import TaskLogger from "../../Utils/TaskLogger";
import WorkspaceManager from "../../Utils/WorkspaceManager";

const HEAD_BRANCH: string = "oneuptime/fix-checkout-42";
const BASE_BRANCH: string = "main";

function makeCiRepairDetails(
  overrides?: Partial<GitHubTaskDetails>,
): GitHubTaskDetails {
  return {
    taskType: CodeFixTaskType.GitHubPullRequestRevision,
    commandType: "revise",
    instruction:
      "Automated CI repair (attempt 1 of 2): fix the failing CI check(s): Unit Tests, Typecheck.",
    triggeredByLogin: null,
    repository: {
      id: ObjectID.generate().toString(),
      name: "checkout",
      organizationName: "acme",
      repositoryName: "checkout",
      mainBranchName: BASE_BRANCH,
      setupCommand: null,
      buildCommand: null,
      testCommand: null,
    },
    issue: null,
    pullRequest: {
      number: 42,
      title: "fix: guard null cart item",
      body: "Prevents TypeError when cart item is undefined.",
      htmlUrl: "https://github.com/acme/checkout/pull/42",
      headRefName: HEAD_BRANCH,
      isFromFork: false,
      headSha: "1111111111111111111111111111111111111111",
      baseRefName: BASE_BRANCH,
      authorLogin: "oneuptime[bot]",
      changedFilesCount: 1,
      additions: 10,
      deletions: 2,
    },
    files: [
      {
        filename: "src/cart.ts",
        status: "modified",
        additions: 10,
        deletions: 2,
        patch: "@@ -1,3 +1,5 @@\n+if (!item) return 0;",
      },
    ],
    filesTruncated: false,
    comments: [],
    ciRepair: {
      attemptNumber: 1,
      maxAttempts: 2,
      triggerSource: "github_check_run",
      headSha: "1111111111111111111111111111111111111111",
      failingCheckNames: ["Unit Tests", "Typecheck"],
      failureSummary:
        "### Check: Typecheck\nsrc/cart.ts(12,5): error TS2322: Type 'number' is not assignable to type 'string'.",
    },
    ...overrides,
  };
}

function makeTaskContext(data: {
  details: GitHubTaskDetails;
  token?: Partial<RepositoryToken>;
}): TaskContext {
  const token: RepositoryToken = {
    token: "ghs_test_token",
    expiresAt: new Date(Date.now() + 3600_000),
    repositoryUrl: "https://github.com/acme/checkout.git",
    organizationName: "acme",
    repositoryName: "checkout",
    ...data.token,
  };

  const backendAPI: BackendAPI = {
    getGitHubTaskDetails: jest.fn().mockResolvedValue(data.details),
    getRepositoryToken: jest.fn().mockResolvedValue(token),
  } as unknown as BackendAPI;

  const taskLogger: TaskLogger = {
    info: jest.fn().mockResolvedValue(undefined),
    debug: jest.fn().mockResolvedValue(undefined),
    warning: jest.fn().mockResolvedValue(undefined),
    error: jest.fn().mockResolvedValue(undefined),
    logProcessOutput: jest.fn(),
    flush: jest.fn().mockResolvedValue(undefined),
  } as unknown as TaskLogger;

  return {
    taskId: ObjectID.generate(),
    projectId: ObjectID.generate(),
    taskType: data.details.taskType,
    startedAt: new Date(0),
    backendAPI,
    logger: taskLogger,
  };
}

describe("GitHubPullRequestRevisionTaskHandler system-authored CI auto-repair", () => {
  let capturedPrompts: Array<string>;
  let cloneSpy: jest.SpyInstance;
  let addPathsSpy: jest.SpyInstance;
  let commitSpy: jest.SpyInstance;
  let pushSpy: jest.SpyInstance;
  let createBranchSpy: jest.SpyInstance;
  let agentResult: CodeAgentResult;

  beforeEach(() => {
    capturedPrompts = [];
    agentResult = {
      success: true,
      summary: "Fixed return type mismatch in src/cart.ts.",
      filesModified: ["src/cart.ts"],
      logs: [],
      exitCode: 0,
    };

    jest.spyOn(WorkspaceManager, "createWorkspace").mockResolvedValue({
      workspacePath: "/tmp/workspace-ci-repair",
      taskId: "task-1",
      createdAt: new Date(),
    });
    jest
      .spyOn(WorkspaceManager, "deleteWorkspace")
      .mockResolvedValue(undefined);

    cloneSpy = jest
      .spyOn(RepositoryManager.prototype, "cloneRepository")
      .mockResolvedValue({
        workingDirectory: "/tmp/workspace-ci-repair",
        repositoryPath: "/tmp/workspace-ci-repair/repo",
        baseBranch: HEAD_BRANCH,
      } as CloneResult);
    addPathsSpy = jest
      .spyOn(RepositoryManager.prototype, "addPaths")
      .mockResolvedValue(undefined);
    commitSpy = jest
      .spyOn(RepositoryManager.prototype, "commitChanges")
      .mockResolvedValue(undefined);
    pushSpy = jest
      .spyOn(RepositoryManager.prototype, "pushBranch")
      .mockResolvedValue(undefined);
    createBranchSpy = jest
      .spyOn(RepositoryManager.prototype, "createBranch")
      .mockResolvedValue(undefined);

    jest.spyOn(BuildVerification, "verifyWithRepairs").mockResolvedValue({
      status: "Skipped" as never,
      summary: "",
      repairPaths: [],
      ranCommands: [],
      attempts: 0,
    } as never);

    const fakeAgent: CodeAgent = {
      initialize: jest.fn().mockResolvedValue(undefined),
      onProgress: jest.fn(),
      executeTask: jest.fn().mockImplementation(async (task: CodeAgentTask) => {
        capturedPrompts.push(task.prompt);
        return agentResult;
      }),
      cleanup: jest.fn().mockResolvedValue(undefined),
    } as unknown as CodeAgent;

    jest
      .spyOn(CodeAgentFactory, "createDefaultAgent")
      .mockReturnValue(fakeAgent);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("pushes additive CI repair commit to existing PR branch without creating a branch or PR", async () => {
    const context: TaskContext = makeTaskContext({
      details: makeCiRepairDetails(),
    });

    const result: TaskResult =
      await new GitHubPullRequestRevisionTaskHandler().execute(context);

    expect(result.success).toBe(true);
    expect(result.pullRequestsCreated).toBe(0);
    expect(result.message).toContain("CI repair (attempt 1/2)");
    expect(result.data).toMatchObject({
      revisedPullRequestNumber: 42,
      filesChanged: 1,
      isCiRepair: true,
      ciRepairAttempt: 1,
    });

    // Checks out the pinned PR branch and pushes directly to it (non-force).
    expect(cloneSpy).toHaveBeenCalledWith(
      expect.objectContaining({ baseBranch: HEAD_BRANCH }),
      "/tmp/workspace-ci-repair",
    );
    expect(createBranchSpy).not.toHaveBeenCalled();
    expect(addPathsSpy).toHaveBeenCalledWith("/tmp/workspace-ci-repair/repo", [
      "src/cart.ts",
    ]);
    expect(pushSpy).toHaveBeenCalledTimes(1);
    expect(pushSpy).toHaveBeenCalledWith(
      "/tmp/workspace-ci-repair/repo",
      HEAD_BRANCH,
      expect.objectContaining({ organizationName: "acme" }),
    );

    // System-authored commit message (NOT human review feedback wording).
    const commitMessage: string = commitSpy.mock.calls[0]![1];
    expect(commitMessage).toContain("fix(ci): repair Unit Tests, Typecheck");
    expect(commitMessage).toContain("Automated CI repair attempt 1 of 2");
    expect(commitMessage).not.toContain("Revision requested");

    // System-authored CI-repair prompt with untrusted diagnostic framing.
    expect(capturedPrompts).toHaveLength(1);
    expect(capturedPrompts[0]).toContain("attempt 1 of 2");
    expect(capturedPrompts[0]).toContain("<ci-failure-output>");
    expect(capturedPrompts[0]).toContain("error TS2322");
    expect(capturedPrompts[0]).toContain(
      "Do NOT disable, skip, weaken, or delete failing tests",
    );
    expect(capturedPrompts[0]).not.toContain("## What the person asked for");
  });

  test("forwards codeHost into RepositoryConfig for GitLab CI repair pushes", async () => {
    const gitLabCodeHost: CodeHostRunnerInfo = {
      type: CodeRepositoryType.GitLab,
      hostUrl: "https://gitlab.example.com",
      apiUrl: "https://gitlab.example.com/api/v4",
      webUrl: "https://gitlab.example.com/acme/checkout",
      username: "oauth2",
      projectId: "99",
      hasPullRequests: true,
    };

    const context: TaskContext = makeTaskContext({
      details: makeCiRepairDetails({
        ciRepair: {
          attemptNumber: 2,
          maxAttempts: 2,
          triggerSource: "polling",
          headSha: "2222222222222222222222222222222222222222",
          failingCheckNames: ["jest"],
          failureSummary: "FAIL spec/cart.spec.ts",
        },
      }),
      token: {
        repositoryUrl: "https://gitlab.example.com/acme/checkout.git",
        codeHost: gitLabCodeHost,
      },
    });

    const result: TaskResult =
      await new GitHubPullRequestRevisionTaskHandler().execute(context);

    expect(result.success).toBe(true);
    expect(result.data?.["ciRepairAttempt"]).toBe(2);

    const cloneConfig: RepositoryConfig = cloneSpy.mock.calls[0]![0];
    expect(cloneConfig.codeHost).toEqual(gitLabCodeHost);
    expect(pushSpy.mock.calls[0]![2].codeHost).toEqual(gitLabCodeHost);
  });

  test("refuses CI repair if headRefName equals baseRefName and pushes nothing", async () => {
    cloneSpy.mockResolvedValue({
      workingDirectory: "/tmp/workspace-ci-repair",
      repositoryPath: "/tmp/workspace-ci-repair/repo",
      baseBranch: BASE_BRANCH,
    } as CloneResult);

    const details: GitHubTaskDetails = makeCiRepairDetails();
    details.pullRequest!.headRefName = BASE_BRANCH;

    const result: TaskResult =
      await new GitHubPullRequestRevisionTaskHandler().execute(
        makeTaskContext({ details }),
      );

    expect(result.success).toBe(false);
    expect(result.data?.["isError"]).toBe(true);
    expect(result.message).toContain("head branch matches its base branch");
    expect(commitSpy).not.toHaveBeenCalled();
    expect(pushSpy).not.toHaveBeenCalled();
  });

  test("returns NoFixFound without pushing when code agent modifies no files", async () => {
    agentResult = {
      success: true,
      summary: "Failure is a transient external registry 503.",
      filesModified: [],
      logs: [],
      exitCode: 0,
    };

    const result: TaskResult =
      await new GitHubPullRequestRevisionTaskHandler().execute(
        makeTaskContext({ details: makeCiRepairDetails() }),
      );

    expect(result.success).toBe(false);
    expect(result.data?.["noFixFound"]).toBe(true);
    expect(commitSpy).not.toHaveBeenCalled();
    expect(pushSpy).not.toHaveBeenCalled();
  });
});
