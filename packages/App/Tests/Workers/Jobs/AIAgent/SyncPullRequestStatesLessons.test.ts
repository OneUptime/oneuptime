import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import CodeRepositoryType from "Common/Types/CodeRepository/CodeRepositoryType";
import PullRequestState from "Common/Types/CodeRepository/PullRequestState";
import FixPullRequestCiStatus from "Common/Types/AI/FixPullRequestCiStatus";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import AIRunType from "Common/Types/AI/AIRunType";
import {
  CodeRepositoryLesson,
  CodeRepositoryLessonCategory,
  CodeRepositoryLessonSource,
} from "Common/Types/AI/CodeRepositoryLesson";
import { CodeTaskFileStatus } from "Common/Types/AI/CodeTask";
import URL from "Common/Types/API/URL";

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
import AIRun from "Common/Models/DatabaseModels/AIRun";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import Incident from "Common/Models/DatabaseModels/Incident";
import AIAgentTaskPullRequestService from "Common/Server/Services/AIAgentTaskPullRequestService";
import AIRunService from "Common/Server/Services/AIRunService";
import IncidentService from "Common/Server/Services/IncidentService";
import CodeRepositoryLessonStore, {
  CodeRepositoryLessonStorageBackend,
  createInMemoryLessonStorageBackend,
} from "Common/Server/Utils/AI/CodeFix/CodeRepositoryLessonStore";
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
import GitHubCommits from "Common/Server/Utils/CodeRepository/GitHub/GitHubCommits";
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
  aiRunId?: ObjectID;
  carriedIncidentIds?: Array<string>;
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
  pr.aiRunId = data.aiRunId || ObjectID.generate();
  pr.pullRequestNumber = data.number;
  pr.pullRequestUrl = URL.fromString(
    `https://github.com/acme/checkout/pull/${data.number}`,
  );
  pr.title = `Fix checkout issue #${data.number}`;
  pr.headRefName = `oneuptime/fix-${data.number}`;
  pr.repoOrganizationName = "acme";
  pr.repoName = "checkout";
  pr.pullRequestState = PullRequestState.Open;

  if (data.carriedIncidentIds) {
    pr.carriedIncidentIds = data.carriedIncidentIds;
  }

  return pr;
}

function makeRunForPr(pr: AIAgentTaskPullRequest): AIRun {
  const run: AIRun = new AIRun();
  run.id = pr.aiRunId!;
  run._id = pr.aiRunId!.toString();
  run.projectId = pr.projectId!;
  run.runType = AIRunType.CodeFix;
  run.codeFixTaskType = CodeFixTaskType.FixException;
  run.codeChanges = {
    isTruncated: false,
    files: [
      {
        path: "src/checkout/pricing.ts",
        status: CodeTaskFileStatus.Modified,
        additions: 6,
        deletions: 1,
        patch: "+const price = item?.price ?? 0;",
      },
    ],
  };
  return run;
}

describe("SyncPullRequestStates repository PR learning memory hooks", () => {
  let backend: CodeRepositoryLessonStorageBackend;

  beforeEach(() => {
    mockCursors.clear();
    findDue.mockReset();
    isBound.mockReset();
    isBound.mockResolvedValue(true as never);

    backend = createInMemoryLessonStorageBackend();
    CodeRepositoryLessonStore.setStorageBackendForTests(backend);

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest.spyOn(FixPullRequestRead, "record").mockResolvedValue(undefined);
    jest
      .spyOn(GitHubPullRequestDeliveries, "hasReceived")
      .mockResolvedValue(true);
    jest
      .spyOn(GitHubCheckSuiteDeliveries, "hasReceived")
      .mockResolvedValue(false);
    jest.spyOn(GitHubUtil, "getInstallationAccessToken").mockResolvedValue({
      token: "tok_test",
      expiresAt: OneUptimeDate.addRemoveHours(NOW, 1),
    } as GitHubInstallationToken);
    jest
      .spyOn(GitHubUtil, "getCheckRunsConclusionWithToken")
      .mockResolvedValue({
        conclusion: FixPullRequestCiStatus.Green,
        total: 2,
        completed: 2,
        failed: 0,
        pending: 0,
      } as GitHubCheckRunsSummary);
  });

  afterEach(() => {
    CodeRepositoryLessonStore.setStorageBackendForTests(null);
    jest.restoreAllMocks();
  });

  test("extracts and stores HumanMergedEdit lessons when a GitHub PR merges after human follow-up commits", async () => {
    const pr: AIAgentTaskPullRequest = makePullRequest({
      number: 55,
      host: CodeRepositoryType.GitHub,
    });
    findDue.mockResolvedValue([pr] as never);

    jest
      .spyOn(AIRunService, "findOneById")
      .mockResolvedValue(makeRunForPr(pr) as never);
    jest.spyOn(GitHubUtil, "getPullRequestMergeWithToken").mockResolvedValue({
      state: PullRequestState.Merged,
      mergeCommitSha: "9999999999999999999999999999999999999999",
      mergedAt: NOW,
    } as GitHubPullRequestMerge);
    jest.spyOn(GitHubCommits, "listPullRequestCommits").mockResolvedValue([
      {
        sha: "aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111",
        message: "fix: guard item price",
        authorName: "OneUptime AI Agent",
        authorEmail: "ai-agent@oneuptime.com",
        pullRequestNumbers: [],
      },
      {
        sha: "bbbb2222bbbb2222bbbb2222bbbb2222bbbb2222",
        message: "test: add pricing edge case tests and use OneUptimeDate",
        authorName: "Alice",
        authorLogin: "alice",
        pullRequestNumbers: [],
      },
    ]);
    jest.spyOn(GitHubCommits, "compareWithPatches").mockResolvedValue({
      status: "ahead",
      files: [
        {
          path: "src/checkout/pricing.ts",
          status: "modified",
          additions: 1,
          deletions: 1,
          patch:
            "@@ -10,1 +10,1 @@\n-const ts = new Date();\n+const ts = OneUptimeDate.getCurrentDate();",
        },
        {
          path: "src/checkout/pricing.test.ts",
          status: "added",
          additions: 24,
          deletions: 0,
          patch: "@@ -0,0 +1,2 @@\n+test('handles empty price', () => {});",
        },
      ],
    });
    jest
      .spyOn(GitHubCommits, "listPullRequestReviewComments")
      .mockResolvedValue([]);

    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );

    const stored: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.listLessons(
        pr.projectId!,
        pr.codeRepositoryId!,
        { now: NOW },
      );

    expect(stored.length).toBeGreaterThanOrEqual(2);
    expect(
      stored.some((l: CodeRepositoryLesson): boolean => {
        return (
          l.source === CodeRepositoryLessonSource.HumanMergedEdit &&
          l.category === CodeRepositoryLessonCategory.TestPattern
        );
      }),
    ).toBe(true);
    expect(
      stored.some((l: CodeRepositoryLesson): boolean => {
        return (
          l.source === CodeRepositoryLessonSource.HumanMergedEdit &&
          l.category === CodeRepositoryLessonCategory.CodingConvention
        );
      }),
    ).toBe(true);
  });

  test("extracts and stores RejectedPullRequest lessons when a GitHub PR closes unmerged with human review feedback", async () => {
    const pr: AIAgentTaskPullRequest = makePullRequest({
      number: 56,
      host: CodeRepositoryType.GitHub,
    });
    findDue.mockResolvedValue([pr] as never);

    jest
      .spyOn(AIRunService, "findOneById")
      .mockResolvedValue(makeRunForPr(pr) as never);
    jest.spyOn(GitHubUtil, "getPullRequestMergeWithToken").mockResolvedValue({
      state: PullRequestState.Closed,
    } as GitHubPullRequestMerge);
    jest
      .spyOn(GitHubCommits, "listPullRequestReviewComments")
      .mockResolvedValue([
        {
          id: 901,
          body: "Do not mutate shared pricing cache entries in place in src/checkout/pricing.ts; return a cloned copy instead.",
          authorLogin: "senior-eng",
          isBot: false,
          filePath: "src/checkout/pricing.ts",
          createdAt: NOW.toISOString(),
          reviewState: "CHANGES_REQUESTED",
        },
      ]);

    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );

    const stored: Array<CodeRepositoryLesson> =
      await CodeRepositoryLessonStore.listLessons(
        pr.projectId!,
        pr.codeRepositoryId!,
        { now: NOW },
      );

    expect(stored).toHaveLength(1);
    expect(stored[0]!.source).toBe(
      CodeRepositoryLessonSource.RejectedPullRequest,
    );
    expect(stored[0]!.category).toBe(
      CodeRepositoryLessonCategory.ForbiddenPattern,
    );
    expect(stored[0]!.filePatterns).toContain("src/checkout/pricing.ts");
  });

  test("does NOT invoke lesson capture when PR remains Open", async () => {
    const pr: AIAgentTaskPullRequest = makePullRequest({
      number: 57,
      host: CodeRepositoryType.GitHub,
    });
    findDue.mockResolvedValue([pr] as never);

    jest.spyOn(GitHubUtil, "getPullRequestMergeWithToken").mockResolvedValue({
      state: PullRequestState.Open,
    } as GitHubPullRequestMerge);

    const captureSpy: jest.SpyInstance = jest.spyOn(
      CodeRepositoryLessonStore,
      "captureFromPullRequestTransition",
    );

    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );

    expect(captureSpy).not.toHaveBeenCalled();
  });

  test("skips lesson storage when closed PR carried a private incident", async () => {
    const privateIncidentId: ObjectID = ObjectID.generate();
    const pr: AIAgentTaskPullRequest = makePullRequest({
      number: 58,
      host: CodeRepositoryType.GitHub,
      carriedIncidentIds: [privateIncidentId.toString()],
    });
    findDue.mockResolvedValue([pr] as never);

    jest
      .spyOn(AIRunService, "findOneById")
      .mockResolvedValue(makeRunForPr(pr) as never);
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([
      {
        _id: privateIncidentId.toString(),
        isPrivate: true,
      } as unknown as Incident,
    ]);
    jest.spyOn(GitHubUtil, "getPullRequestMergeWithToken").mockResolvedValue({
      state: PullRequestState.Closed,
    } as GitHubPullRequestMerge);
    const reviewCommentsSpy: jest.SpyInstance = jest.spyOn(
      GitHubCommits,
      "listPullRequestReviewComments",
    );

    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );

    expect(reviewCommentsSpy).not.toHaveBeenCalled();
    expect(
      await CodeRepositoryLessonStore.listLessons(
        pr.projectId!,
        pr.codeRepositoryId!,
        { now: NOW },
      ),
    ).toEqual([]);
  });

  test("captures lessons on GitLab/Forgejo transition and stays best-effort if host review read throws", async () => {
    const pr: AIAgentTaskPullRequest = makePullRequest({
      number: 60,
      host: CodeRepositoryType.GitLab,
    });

    const reader: Partial<CodeHostReader> = {
      canTrackPullRequests: true,
      getPullRequestState: jest.fn().mockResolvedValue({
        state: PullRequestState.Closed,
        ci: null,
      }),
    };

    jest
      .spyOn(CodeHostAccess, "getReader")
      .mockResolvedValue(reader as CodeHostReader);

    const captureSpy: jest.SpyInstance = jest
      .spyOn(CodeRepositoryLessonStore, "captureFromPullRequestTransition")
      .mockResolvedValue({
        recorded: [],
        addedCount: 0,
        reinforcedCount: 0,
        evictedCount: 0,
      });

    await syncPullRequestOnCodeHost({
      pullRequest: pr,
      readerByRepositoryId: new Map(),
      taskTypeByRunId: new Map(),
    });

    expect(captureSpy).toHaveBeenCalledTimes(1);
    expect(captureSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        pullRequest: pr,
        newState: PullRequestState.Closed,
      }),
    );

    // Open GitLab MR does not trigger transition lesson capture.
    captureSpy.mockClear();
    (reader.getPullRequestState as jest.Mock).mockResolvedValue({
      state: PullRequestState.Open,
      ci: null,
    });

    await syncPullRequestOnCodeHost({
      pullRequest: pr,
      readerByRepositoryId: new Map(),
      taskTypeByRunId: new Map(),
    });

    expect(captureSpy).not.toHaveBeenCalled();
  });
});
