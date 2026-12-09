import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import CodeRepositoryType from "Common/Types/CodeRepository/CodeRepositoryType";
import PullRequestState from "Common/Types/CodeRepository/PullRequestState";
import FixPullRequestCiStatus from "Common/Types/AI/FixPullRequestCiStatus";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};
const mockCursors: Map<string, string> = new Map<string, string>();

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, _options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: {
      getString: jest.fn(
        async (_namespace: string, key: string): Promise<string | null> => {
          return mockCursors.get(key) || null;
        },
      ),
      setString: jest.fn(
        async (_namespace: string, key: string, value: string) => {
          mockCursors.set(key, value);
        },
      ),
    },
  };
});

jest.mock("Common/Server/Services/AIAgentTaskPullRequestService", () => {
  return {
    __esModule: true,
    default: { findBy: jest.fn(), updateOneById: jest.fn() },
  };
});

jest.mock(
  "Common/Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding",
  () => {
    return {
      __esModule: true,
      default: { isRepositoryInstallationBound: jest.fn() },
    };
  },
);

import AIAgentTaskPullRequest from "Common/Models/DatabaseModels/AIAgentTaskPullRequest";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import AIAgentTaskPullRequestService from "Common/Server/Services/AIAgentTaskPullRequestService";
import CiFailureAutoRepair, {
  CiFailureAutoRepairOutcome,
} from "Common/Server/Utils/AI/CodeFix/CiFailureAutoRepair";
import FixPullRequestRead from "Common/Server/Utils/AI/CodeFix/FixPullRequestRead";
import CodeHostAccess, {
  CodeHostReader,
} from "Common/Server/Utils/CodeRepository/CodeHost/CodeHostAccess";
import GitHubUtil, {
  GitHubCheckRunsSummary,
  GitHubInstallationToken,
  GitHubPullRequestMerge,
} from "Common/Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubCheckSuiteDeliveries from "Common/Server/Utils/CodeRepository/GitHub/GitHubCheckSuiteDeliveries";
import GitHubInstallationBinding from "Common/Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import GitHubPullRequestDeliveries from "Common/Server/Utils/CodeRepository/GitHub/GitHubPullRequestDeliveries";
import {
  SYNC_PULL_REQUEST_STATES_JOB_NAME,
  syncPullRequestOnCodeHost,
} from "../../../../FeatureSet/Workers/Jobs/AIAgent/SyncPullRequestStates";

const findDue: jest.Mock = AIAgentTaskPullRequestService.findBy as never;
const isBound: jest.Mock =
  GitHubInstallationBinding.isRepositoryInstallationBound as never;

const NOW: Date = new Date("2026-12-07T12:00:00.000Z");

function makePullRequest(data: {
  number: number;
  host: CodeRepositoryType;
}): AIAgentTaskPullRequest {
  const repo: CodeRepository = new CodeRepository();
  repo.id = ObjectID.generate();
  repo._id = repo.id.toString();
  repo.projectId = ObjectID.generate();
  repo.organizationName = "acme";
  repo.repositoryName = "checkout";
  repo.repositoryHostedAt = data.host;

  if (data.host === CodeRepositoryType.GitHub) {
    repo.gitHubAppInstallationId = "4242";
  }

  const pr: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
  pr.id = ObjectID.generate();
  pr.projectId = repo.projectId;
  pr.codeRepositoryId = repo.id;
  pr.codeRepository = repo;
  pr.pullRequestNumber = data.number;
  pr.headRefName = `oneuptime/fix-${data.number}`;
  pr.repoOrganizationName = "acme";
  pr.repoName = "checkout";
  pr.pullRequestState = PullRequestState.Open;
  return pr;
}

describe("SyncPullRequestStates CI failure auto-repair backstop", () => {
  let repairSpy: jest.SpyInstance;

  beforeEach(() => {
    mockCursors.clear();
    findDue.mockReset();
    isBound.mockReset();
    isBound.mockResolvedValue(true as never);

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest.spyOn(FixPullRequestRead, "record").mockResolvedValue(undefined);
    jest
      .spyOn(GitHubPullRequestDeliveries, "hasReceived")
      .mockResolvedValue(true);
    jest
      .spyOn(GitHubCheckSuiteDeliveries, "hasReceived")
      .mockResolvedValue(false);
    jest.spyOn(GitHubUtil, "getInstallationAccessToken").mockResolvedValue({
      token: "ghs_test",
      expiresAt: OneUptimeDate.addRemoveHours(NOW, 1),
    } as GitHubInstallationToken);

    repairSpy = jest
      .spyOn(CiFailureAutoRepair, "tryEnqueueFromPolling")
      .mockResolvedValue({
        enqueued: true,
        outcome: CiFailureAutoRepairOutcome.Enqueued,
        aiRunId: ObjectID.generate(),
        attemptNumber: 1,
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("triggers CiFailureAutoRepair for an open GitHub PR whose CI is Red", async () => {
    const pr: AIAgentTaskPullRequest = makePullRequest({
      number: 42,
      host: CodeRepositoryType.GitHub,
    });
    findDue.mockResolvedValue([pr] as never);

    jest.spyOn(GitHubUtil, "getPullRequestMergeWithToken").mockResolvedValue({
      state: PullRequestState.Open,
    } as GitHubPullRequestMerge);
    jest
      .spyOn(GitHubUtil, "getCheckRunsConclusionWithToken")
      .mockResolvedValue({
        conclusion: FixPullRequestCiStatus.Red,
        total: 2,
        completed: 2,
        failed: 1,
        pending: 0,
      } as GitHubCheckRunsSummary);

    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );

    expect(repairSpy).toHaveBeenCalledTimes(1);
    expect(repairSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        pullRequest: pr,
        installationId: "4242",
        organizationName: "acme",
        repositoryName: "checkout",
      }),
    );
  });

  test("does NOT trigger CiFailureAutoRepair for Green, Pending, or Merged GitHub PRs", async () => {
    const greenPr: AIAgentTaskPullRequest = makePullRequest({
      number: 1,
      host: CodeRepositoryType.GitHub,
    });
    const mergedRedPr: AIAgentTaskPullRequest = makePullRequest({
      number: 2,
      host: CodeRepositoryType.GitHub,
    });
    findDue.mockResolvedValue([greenPr, mergedRedPr] as never);

    jest
      .spyOn(GitHubUtil, "getPullRequestMergeWithToken")
      .mockImplementation(
        async (
          args: Parameters<typeof GitHubUtil.getPullRequestMergeWithToken>[0],
        ) => {
          return {
            state:
              args.pullRequestNumber === 2
                ? PullRequestState.Merged
                : PullRequestState.Open,
          };
        },
      );
    jest
      .spyOn(GitHubUtil, "getCheckRunsConclusionWithToken")
      .mockImplementation(
        async (
          args: Parameters<
            typeof GitHubUtil.getCheckRunsConclusionWithToken
          >[0],
        ) => {
          return {
            conclusion: args.headRefName.endsWith("-2")
              ? FixPullRequestCiStatus.Red
              : FixPullRequestCiStatus.Green,
            total: 2,
            completed: 2,
            failed: args.headRefName.endsWith("-2") ? 1 : 0,
            pending: 0,
          };
        },
      );

    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );

    expect(repairSpy).not.toHaveBeenCalled();
  });

  test("triggers CiFailureAutoRepair for an open GitLab MR whose pipeline is Red", async () => {
    const pr: AIAgentTaskPullRequest = makePullRequest({
      number: 19,
      host: CodeRepositoryType.GitLab,
    });

    const reader: Partial<CodeHostReader> = {
      canTrackPullRequests: true,
      getPullRequestState: jest.fn().mockResolvedValue({
        state: PullRequestState.Open,
        ci: {
          conclusion: FixPullRequestCiStatus.Red,
          total: 1,
          completed: 1,
          failed: 1,
          pending: 0,
        },
      }),
    };

    jest
      .spyOn(CodeHostAccess, "getReader")
      .mockResolvedValue(reader as CodeHostReader);

    const taskTypeByRunId: Map<string, CodeFixTaskType> = new Map();

    await syncPullRequestOnCodeHost({
      pullRequest: pr,
      readerByRepositoryId: new Map(),
      taskTypeByRunId,
    });

    expect(repairSpy).toHaveBeenCalledTimes(1);
    expect(repairSpy).toHaveBeenCalledWith({
      pullRequest: pr,
      taskTypeByRunId,
    });
  });

  test("does NOT trigger CiFailureAutoRepair for a GitLab MR that is Green or Closed", async () => {
    const pr: AIAgentTaskPullRequest = makePullRequest({
      number: 20,
      host: CodeRepositoryType.GitLab,
    });

    const reader: Partial<CodeHostReader> = {
      canTrackPullRequests: true,
      getPullRequestState: jest.fn().mockResolvedValue({
        state: PullRequestState.Closed,
        ci: {
          conclusion: FixPullRequestCiStatus.Red,
          total: 1,
          completed: 1,
          failed: 1,
          pending: 0,
        },
      }),
    };

    jest
      .spyOn(CodeHostAccess, "getReader")
      .mockResolvedValue(reader as CodeHostReader);

    await syncPullRequestOnCodeHost({
      pullRequest: pr,
      readerByRepositoryId: new Map(),
      taskTypeByRunId: new Map(),
    });

    expect(repairSpy).not.toHaveBeenCalled();
  });
});
