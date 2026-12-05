import JobDeadline, {
  JOB_DEADLINE_GRACE_MS,
} from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";
import CodeRepositoryType from "Common/Types/CodeRepository/CodeRepositoryType";
import { EVERY_THIRTY_MINUTES } from "Common/Utils/CronTime";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * AIAgent:SyncPullRequestStates STOPS AT ITS DEADLINE (#12154).
 *
 * Every half hour it reads every open pull request OneUptime's AI agent made,
 * and asks its host - two or three calls each - whether it merged, closed or
 * changed CI. It had the 5-minute default limit and no deadline: a run that
 * went past 5 minutes was failed and went on, and the next could start beside
 * it, calling the same hosts for the same pull requests. Now it has a limit of
 * its own, starts no pull request once its deadline has passed, and the next
 * run starts with the ones this one did not reach. Where the last run was is
 * kept in Valkey: here, in a map.
 *
 * A pull request's GitHub installation is checked against its project first
 * (GitHubInstallationBinding): here that check is the test's hook into the
 * middle of a run, and says no, so nothing is called on GitHub.
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

interface CronOptions {
  schedule: string;
  runOnStartup: boolean;
  timeoutInMS?: number;
}

const mockCapturedJobs: Record<string, CronHandler> = {};
const mockCapturedOptions: Record<string, CronOptions> = {};
const mockCursors: Map<string, string> = new Map<string, string>();

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
        mockCapturedOptions[jobName] = options as CronOptions;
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
import GitHubInstallationBinding from "Common/Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import logger from "Common/Server/Utils/Logger";
import {
  SYNC_PULL_REQUEST_STATES_JOB_NAME,
  SYNC_PULL_REQUEST_STATES_TIME_LIMIT_MS,
} from "../../../../FeatureSet/Workers/Jobs/AIAgent/SyncPullRequestStates";

const findOpenPullRequests: jest.Mock =
  AIAgentTaskPullRequestService.findBy as never;
const isBound: jest.Mock =
  GitHubInstallationBinding.isRepositoryInstallationBound as never;

// Each pull request's project is its own, so the binding check says whose it is.
const PULL_REQUESTS: Array<{ id: string; projectId: string }> = [
  {
    id: "30000000-0000-4000-8000-000000012154",
    projectId: "30000000-0000-4000-8000-0000000000aa",
  },
  {
    id: "10000000-0000-4000-8000-000000012154",
    projectId: "10000000-0000-4000-8000-0000000000aa",
  },
  {
    id: "20000000-0000-4000-8000-000000012154",
    projectId: "20000000-0000-4000-8000-0000000000aa",
  },
];

function pullRequest(data: {
  id: string;
  projectId: string;
}): AIAgentTaskPullRequest {
  const repository: CodeRepository = new CodeRepository();
  repository.projectId = new ObjectID(data.projectId);
  repository.gitHubAppInstallationId = "4242";
  repository.organizationName = "acme";
  repository.repositoryName = "api";
  repository.repositoryHostedAt = CodeRepositoryType.GitHub;

  const made: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
  made.id = new ObjectID(data.id);
  made.projectId = new ObjectID(data.projectId);
  made.pullRequestNumber = 7;
  made.codeRepository = repository;
  return made;
}

// The projects whose pull requests a run started, in order.
let checked: Array<string>;
let onCheck: (projectId: string) => void;

async function runJob(deadline?: JobDeadline): Promise<void> {
  await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(deadline);
}

function startedIds(): Array<string> {
  return checked.map((projectId: string): string => {
    return PULL_REQUESTS.find((entry: { projectId: string }): boolean => {
      return entry.projectId === projectId;
    })!.id;
  });
}

beforeEach(() => {
  mockCursors.clear();
  checked = [];
  onCheck = (): void => {};
  findOpenPullRequests.mockReset();
  isBound.mockReset();
  (logger.warn as jest.Mock).mockReset();

  findOpenPullRequests.mockResolvedValue(
    PULL_REQUESTS.map(pullRequest) as never,
  );
  isBound.mockImplementation((async (repository: {
    projectId: ObjectID;
  }): Promise<boolean> => {
    checked.push(repository.projectId.toString());
    onCheck(repository.projectId.toString());
    return false;
  }) as never);
});

describe("AIAgent:SyncPullRequestStates", () => {
  test("keeps its name and half-hourly schedule, with a limit of its own that ends well before its next run", () => {
    expect(SYNC_PULL_REQUEST_STATES_JOB_NAME).toBe(
      "AIAgent:SyncPullRequestStates",
    );
    expect(mockCapturedOptions[SYNC_PULL_REQUEST_STATES_JOB_NAME]).toEqual({
      schedule: EVERY_THIRTY_MINUTES,
      runOnStartup: false,
      timeoutInMS: SYNC_PULL_REQUEST_STATES_TIME_LIMIT_MS,
    });
    expect(SYNC_PULL_REQUEST_STATES_TIME_LIMIT_MS).toBe(10 * 60 * 1000);
    expect(
      SYNC_PULL_REQUEST_STATES_TIME_LIMIT_MS + JOB_DEADLINE_GRACE_MS,
    ).toBeLessThan(30 * 60 * 1000);
  });

  test("with time to spare, every open pull request once, in order of id", async () => {
    await runJob(new JobDeadline());

    expect(startedIds()).toEqual([
      "10000000-0000-4000-8000-000000012154",
      "20000000-0000-4000-8000-000000012154",
      "30000000-0000-4000-8000-000000012154",
    ]);
    expect(mockCursors.get(SYNC_PULL_REQUEST_STATES_JOB_NAME)).toBe(
      "30000000-0000-4000-8000-000000012154",
    );
  });

  test("a deadline that passed before the run reaches no pull request", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    await runJob(deadline);

    expect(checked).toEqual([]);
  });

  test("starts no pull request once its deadline has passed, and the next run carries on with the rest", async () => {
    const deadline: JobDeadline = new JobDeadline();
    onCheck = (projectId: string): void => {
      if (projectId === "10000000-0000-4000-8000-0000000000aa") {
        deadline.end();
      }
    };

    await runJob(deadline);

    expect(startedIds()).toEqual(["10000000-0000-4000-8000-000000012154"]);
    expect(logger.warn).toHaveBeenCalledWith(
      `${SYNC_PULL_REQUEST_STATES_JOB_NAME}: started 1 of 3 before its deadline passed; its next run carries on with the rest.`,
    );

    checked = [];
    onCheck = (): void => {};

    await runJob(new JobDeadline());

    expect(startedIds()).toEqual([
      "20000000-0000-4000-8000-000000012154",
      "30000000-0000-4000-8000-000000012154",
      "10000000-0000-4000-8000-000000012154",
    ]);
  });

  test("run without a deadline (as by hand), every open pull request", async () => {
    await runJob();

    expect(checked).toHaveLength(3);
  });
});
