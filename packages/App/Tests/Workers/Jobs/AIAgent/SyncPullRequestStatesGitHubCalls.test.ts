import JobDeadline from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import CodeRepositoryType from "Common/Types/CodeRepository/CodeRepositoryType";
import PullRequestState from "Common/Types/CodeRepository/PullRequestState";
import FixPullRequestCiStatus from "Common/Types/AI/FixPullRequestCiStatus";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * AIAgent:SyncPullRequestStates ASKS GITHUB ABOUT AN OPEN PULL REQUEST ONCE A
 * DAY, NOT 48 TIMES (#12368).
 *
 * It asked GitHub about every open pull request of OneUptime's AI agent
 * every half hour - its state, and its CI - two calls each, from the
 * installation's own rate limit, for as long as it stayed open: 96 calls a
 * day each. GitHub's pull request webhook now says when one merges, closes
 * or gets new commits (GitHubFixPullRequestEvents), and the sweep reads each
 * open one on GitHub once a day besides, when its row says it is due
 * (nextSyncAt) - every run, as before, where the installation's pull
 * request deliveries do not reach the server (GitHubPullRequestDeliveries).
 * Where its check suite deliveries do too (GitHubCheckSuiteDeliveries,
 * #12612), running CI is not read on every run: the check suite webhook
 * says when it finishes. Here, a day of the job's 48 runs against a fake
 * GitHub that counts its calls; the rows and the clock are the test's.
 */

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
import GitHubInstallationBinding from "Common/Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import GitHubCheckSuiteDeliveries from "Common/Server/Utils/CodeRepository/GitHub/GitHubCheckSuiteDeliveries";
import GitHubPullRequestDeliveries, {
  GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
} from "Common/Server/Utils/CodeRepository/GitHub/GitHubPullRequestDeliveries";
import GitHubUtil, {
  GitHubCheckRunsSummary,
  GitHubInstallationToken,
  GitHubPullRequestMerge,
} from "Common/Server/Utils/CodeRepository/GitHub/GitHub";
import {
  NEXT_RUN_READ_INTERVAL_MINUTES,
  PENDING_CI_READ_HOURS,
  SYNC_PULL_REQUEST_STATES_JOB_NAME,
  nextGitHubReadAt,
} from "../../../../FeatureSet/Workers/Jobs/AIAgent/SyncPullRequestStates";

const findDue: jest.Mock = AIAgentTaskPullRequestService.findBy as never;
const update: jest.Mock = AIAgentTaskPullRequestService.updateOneById as never;
const isBound: jest.Mock =
  GitHubInstallationBinding.isRepositoryInstallationBound as never;

const START: Date = new Date("2026-12-03T00:00:00.000Z");
const RUNS_A_DAY: number = 48;

let clock: Date;
// The open pull requests, as their rows hold them.
let rows: Array<AIAgentTaskPullRequest>;
// GitHub's calls, by pull request number.
let calls: Map<number, number>;
let tokenRequests: number;
let ciConclusion: FixPullRequestCiStatus;
let deliveriesAsked: number;
let checkSuiteDeliveriesAsked: number;

function pullRequest(data: {
  number: number;
  installationId?: string;
  projectId?: string;
}): AIAgentTaskPullRequest {
  const repository: CodeRepository = new CodeRepository();
  repository._id = ObjectID.generate().toString();
  repository.projectId = new ObjectID(
    data.projectId || "10000000-0000-4000-8000-0000000000aa",
  );
  repository.gitHubAppInstallationId = data.installationId || "4242";
  repository.organizationName = "acme";
  repository.repositoryName = "api";
  repository.repositoryHostedAt = CodeRepositoryType.GitHub;

  const made: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
  made.id = ObjectID.generate();
  made.projectId = repository.projectId;
  made.pullRequestNumber = data.number;
  made.headRefName = `oneuptime/fix-${data.number}`;
  made.pullRequestState = PullRequestState.Open;
  made.codeRepository = repository;
  return made;
}

function count(number: number): void {
  calls.set(number, (calls.get(number) || 0) + 1);
}

function summary(conclusion: FixPullRequestCiStatus): GitHubCheckRunsSummary {
  return {
    conclusion,
    total: 3,
    completed: conclusion === FixPullRequestCiStatus.Pending ? 1 : 3,
    failed: 0,
  } as unknown as GitHubCheckRunsSummary;
}

async function runTheDay(): Promise<void> {
  for (let run: number = 0; run < RUNS_A_DAY; run++) {
    clock = OneUptimeDate.addRemoveMinutes(START, run * 30);
    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );
  }
}

beforeEach(() => {
  clock = START;
  rows = [];
  calls = new Map();
  tokenRequests = 0;
  ciConclusion = FixPullRequestCiStatus.Green;
  mockCursors.clear();

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return clock;
  });

  // The database: the open rows the query asks for, due now or never read.
  findDue.mockReset();
  findDue.mockImplementation((async () => {
    return rows.filter((row: AIAgentTaskPullRequest): boolean => {
      return (
        row.pullRequestState === PullRequestState.Open &&
        (!row.nextSyncAt || row.nextSyncAt.getTime() <= clock.getTime())
      );
    });
  }) as never);

  update.mockReset();
  update.mockImplementation((async (data: {
    id: ObjectID;
    data: Partial<AIAgentTaskPullRequest>;
  }) => {
    const row: AIAgentTaskPullRequest | undefined = rows.find(
      (candidate: AIAgentTaskPullRequest): boolean => {
        return candidate.id!.toString() === data.id.toString();
      },
    );

    Object.assign(row!, data.data);
  }) as never);

  isBound.mockReset();
  isBound.mockResolvedValue(true as never);

  // The installation's pull request deliveries reach the server.
  deliveriesAsked = 0;
  jest
    .spyOn(GitHubPullRequestDeliveries, "hasReceived")
    .mockImplementation(async (): Promise<boolean> => {
      deliveriesAsked++;
      return true;
    });

  // Its check suite deliveries do not, unless a test says otherwise.
  checkSuiteDeliveriesAsked = 0;
  jest
    .spyOn(GitHubCheckSuiteDeliveries, "hasReceived")
    .mockImplementation(async (): Promise<boolean> => {
      checkSuiteDeliveriesAsked++;
      return false;
    });

  jest
    .spyOn(GitHubUtil, "getInstallationAccessToken")
    .mockImplementation((async (): Promise<GitHubInstallationToken> => {
      tokenRequests++;
      return {
        token: "t",
        expiresAt: OneUptimeDate.addRemoveHours(clock, 1),
      } as unknown as GitHubInstallationToken;
    }) as never);

  jest
    .spyOn(GitHubUtil, "getPullRequestMergeWithToken")
    .mockImplementation((async (data: {
      pullRequestNumber: number;
    }): Promise<GitHubPullRequestMerge> => {
      count(data.pullRequestNumber);
      return { state: PullRequestState.Open };
    }) as never);

  jest
    .spyOn(GitHubUtil, "getCheckRunsConclusionWithToken")
    .mockImplementation((async (data: {
      headRefName: string;
    }): Promise<GitHubCheckRunsSummary> => {
      count(Number(data.headRefName.split("-").pop()));
      return summary(ciConclusion);
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("AIAgent:SyncPullRequestStates, a day of it, on GitHub", () => {
  test("asks for the open pull requests due for a read, the longest overdue first", async () => {
    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );

    const read: {
      query: Record<string, unknown>;
      sort: Record<string, unknown>;
    } = findDue.mock.calls[0]![0] as never;

    expect(read.query["pullRequestState"]).toBe(PullRequestState.Open);
    expect(read.query["nextSyncAt"]).toBeDefined();
    expect(read.sort).toEqual({ nextSyncAt: SortOrder.Ascending });
  });

  test("three open pull requests nobody touches: two calls each in the day, not 96", async () => {
    rows = [1, 2, 3].map((number: number) => {
      return pullRequest({ number });
    });

    await runTheDay();

    expect(Object.fromEntries(calls)).toEqual({ 1: 2, 2: 2, 3: 2 });
    // One token for the installation, for the one run that read them.
    expect(tokenRequests).toBe(1);

    for (const row of rows) {
      expect(row.ciStatus).toBe(FixPullRequestCiStatus.Green);
      expect(row.nextSyncAt).toEqual(
        OneUptimeDate.addRemoveMinutes(
          START,
          GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
        ),
      );
    }
  });

  test("a pull request with new commits is read on the next run, and a day after that", async () => {
    const row: AIAgentTaskPullRequest = pullRequest({ number: 7 });
    rows = [row];

    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );
    expect(calls.get(7)).toBe(2);

    // The webhook, on new commits at 10:00.
    clock = OneUptimeDate.addRemoveHours(START, 10);
    row.nextSyncAt = clock;

    await runTheDay();

    // Once at 00:00, once at 10:00 - and not again before 10:00 the next day.
    expect(calls.get(7)).toBe(4);
  });

  test("CI still running is read on every run, for six hours, then once a day", async () => {
    rows = [pullRequest({ number: 9 })];
    ciConclusion = FixPullRequestCiStatus.Pending;

    await runTheDay();

    // 00:00 to 06:00, every half hour: 13 reads, two calls each.
    expect(calls.get(9)).toBe(2 * (PENDING_CI_READ_HOURS * 2 + 1));
    expect(rows[0]!.ciStatus).toBe(FixPullRequestCiStatus.Pending);
  });

  test("CI that finishes while it is read on every run is read once a day from then", async () => {
    rows = [pullRequest({ number: 11 })];
    ciConclusion = FixPullRequestCiStatus.Pending;

    // Running at 00:00 and 00:30; green from 01:00.
    jest
      .spyOn(GitHubUtil, "getCheckRunsConclusionWithToken")
      .mockImplementation((async (): Promise<GitHubCheckRunsSummary> => {
        count(11);
        return summary(
          clock.getTime() < OneUptimeDate.addRemoveHours(START, 1).getTime()
            ? FixPullRequestCiStatus.Pending
            : FixPullRequestCiStatus.Green,
        );
      }) as never);

    await runTheDay();

    expect(calls.get(11)).toBe(2 * 3);
    expect(rows[0]!.ciStatus).toBe(FixPullRequestCiStatus.Green);
  });

  test("a suspended installation costs two token requests a run, not two per pull request", async () => {
    rows = [1, 2, 3].map((number: number) => {
      return pullRequest({ number });
    });

    jest
      .spyOn(GitHubUtil, "getInstallationAccessToken")
      .mockImplementation((async (): Promise<GitHubInstallationToken> => {
        tokenRequests++;
        throw new Error("This installation has been suspended");
      }) as never);

    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );

    // With Checks, then without: two requests for the installation, once.
    expect(tokenRequests).toBe(2);
    expect(calls.size).toBe(0);

    // Still due: read once the installation is back.
    for (const row of rows) {
      expect(row.nextSyncAt).toBeUndefined();
    }
  });

  test("whether a project owns its installation, and whether its deliveries arrive, is asked once a run, not once per pull request", async () => {
    rows = [1, 2, 3].map((number: number) => {
      return pullRequest({ number });
    });

    await mockCapturedJobs[SYNC_PULL_REQUEST_STATES_JOB_NAME]!(
      new JobDeadline(),
    );

    expect(isBound).toHaveBeenCalledTimes(1);
    expect(deliveriesAsked).toBe(1);
    expect(checkSuiteDeliveriesAsked).toBe(1);
  });

  test("an installation whose check suite deliveries arrive: CI still running is read once, and then when a check suite completes, not on every run", async () => {
    rows = [pullRequest({ number: 13 })];
    ciConclusion = FixPullRequestCiStatus.Pending;

    jest
      .spyOn(GitHubCheckSuiteDeliveries, "hasReceived")
      .mockResolvedValue(true);

    await runTheDay();

    // Once at 00:00, two calls; the check suite webhook says when it is done.
    expect(calls.get(13)).toBe(2);
    expect(rows[0]!.ciStatus).toBe(FixPullRequestCiStatus.Pending);
    expect(rows[0]!.nextSyncAt).toEqual(
      OneUptimeDate.addRemoveMinutes(
        START,
        GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
      ),
    );
  });

  test("an installation whose check suite deliveries arrive but whose pull request deliveries do not: every run, as before", async () => {
    rows = [pullRequest({ number: 15 })];
    ciConclusion = FixPullRequestCiStatus.Pending;

    jest
      .spyOn(GitHubCheckSuiteDeliveries, "hasReceived")
      .mockResolvedValue(true);
    jest
      .spyOn(GitHubPullRequestDeliveries, "hasReceived")
      .mockResolvedValue(false);

    await runTheDay();

    expect(calls.get(15)).toBe(2 * RUNS_A_DAY);
  });

  test("an installation whose pull request deliveries have not reached the server: every run, as before", async () => {
    rows = [pullRequest({ number: 5 })];

    jest
      .spyOn(GitHubPullRequestDeliveries, "hasReceived")
      .mockResolvedValue(false);

    await runTheDay();

    // Every run of the day, two calls each.
    expect(calls.get(5)).toBe(2 * RUNS_A_DAY);
  });
});

describe("when a GitHub pull request read now is read next", () => {
  const now: Date = new Date("2026-12-03T12:00:00.000Z");

  function readNextAfter(data: {
    was?: FixPullRequestCiStatus | undefined;
    wasSince?: Date | undefined;
    is: FixPullRequestCiStatus | null;
    pullRequestEventsArrive?: boolean | undefined;
    checkSuiteEventsArrive?: boolean | undefined;
  }): number {
    const row: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();

    if (data.was) {
      row.ciStatus = data.was;
    }

    if (data.wasSince) {
      row.ciStatusAt = data.wasSince;
    }

    return (
      (nextGitHubReadAt({
        pullRequest: row,
        ci: data.is ? summary(data.is) : null,
        now,
        pullRequestEventsArrive: data.pullRequestEventsArrive ?? true,
        checkSuiteEventsArrive: data.checkSuiteEventsArrive ?? false,
      }).getTime() -
        now.getTime()) /
      60000
    );
  }

  test("its installation's pull request deliveries do not reach the server: on the next run, whatever its CI", () => {
    for (const is of [
      FixPullRequestCiStatus.Green,
      FixPullRequestCiStatus.Pending,
      null,
    ]) {
      expect(readNextAfter({ is, pullRequestEventsArrive: false })).toBe(
        NEXT_RUN_READ_INTERVAL_MINUTES,
      );
      expect(
        readNextAfter({
          is,
          pullRequestEventsArrive: false,
          checkSuiteEventsArrive: true,
        }),
      ).toBe(NEXT_RUN_READ_INTERVAL_MINUTES);
    }
  });

  test("running, where its installation's check suite deliveries arrive: a day later, as the check suite webhook says when it finishes", () => {
    expect(
      readNextAfter({
        was: FixPullRequestCiStatus.Green,
        is: FixPullRequestCiStatus.Pending,
        checkSuiteEventsArrive: true,
      }),
    ).toBe(GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES);
    expect(
      readNextAfter({
        is: FixPullRequestCiStatus.Green,
        checkSuiteEventsArrive: true,
      }),
    ).toBe(GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES);
  });

  test("settled, or not read: a day later, give or take five minutes", () => {
    expect(readNextAfter({ is: FixPullRequestCiStatus.Green })).toBe(
      GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
    );
    expect(readNextAfter({ is: FixPullRequestCiStatus.Red })).toBe(
      GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
    );
    expect(readNextAfter({ is: null })).toBe(
      GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
    );
    expect(GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES).toBe(24 * 60 - 5);
  });

  test("running: on the next run, while it has run for less than six hours", () => {
    expect(
      readNextAfter({
        was: FixPullRequestCiStatus.Green,
        is: FixPullRequestCiStatus.Pending,
      }),
    ).toBe(NEXT_RUN_READ_INTERVAL_MINUTES);
    expect(
      readNextAfter({
        was: FixPullRequestCiStatus.Pending,
        wasSince: OneUptimeDate.addRemoveHours(now, -5),
        is: FixPullRequestCiStatus.Pending,
      }),
    ).toBe(NEXT_RUN_READ_INTERVAL_MINUTES);
    expect(NEXT_RUN_READ_INTERVAL_MINUTES).toBeLessThan(30);
  });

  test("running for six hours or more, or since no one knows when: a day later", () => {
    expect(
      readNextAfter({
        was: FixPullRequestCiStatus.Pending,
        wasSince: OneUptimeDate.addRemoveHours(now, -6),
        is: FixPullRequestCiStatus.Pending,
      }),
    ).toBe(GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES);
    expect(
      readNextAfter({
        was: FixPullRequestCiStatus.Pending,
        is: FixPullRequestCiStatus.Pending,
      }),
    ).toBe(GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES);
  });
});
