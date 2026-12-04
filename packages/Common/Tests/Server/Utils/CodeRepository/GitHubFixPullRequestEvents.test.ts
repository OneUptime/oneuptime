import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import AIAgentTaskPullRequestService from "../../../../Server/Services/AIAgentTaskPullRequestService";
import CodeRepositoryService from "../../../../Server/Services/CodeRepositoryService";
import FixPullRequestRead from "../../../../Server/Utils/AI/CodeFix/FixPullRequestRead";
import GitHubUtil, {
  GitHubCheckRunsSummary,
  GitHubInstallationToken,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubCheckSuiteDeliveries from "../../../../Server/Utils/CodeRepository/GitHub/GitHubCheckSuiteDeliveries";
import GitHubFixPullRequestEvents, {
  GitHubFixPullRequestOutcome,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubFixPullRequestEvents";
import GitHubInstallationBinding from "../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import GitHubPullRequestDeliveries, {
  GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubPullRequestDeliveries";
import logger from "../../../../Server/Utils/Logger";
import FixPullRequestCiStatus from "../../../../Types/AI/FixPullRequestCiStatus";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { SpyInstance } from "jest-mock";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * GITHUB'S PULL REQUEST WEBHOOK, FOR THE AI AGENT'S PULL REQUESTS (#12368).
 *
 * AIAgent:SyncPullRequestStates asked GitHub about every open pull request
 * of OneUptime's AI agent every half hour, two calls each. GitHub says when
 * one merges or closes, and when it gets new commits: on `closed`, its rows
 * say so from the payload, with its CI read once by the head commit; on
 * `synchronize`, the next sweep reads its CI. Only the rows of the
 * repository connected through the delivery's installation, by a project
 * that owns it, are touched. GitHub's check suite webhook says when CI
 * finishes (#12612): its CI is read then, by the commit. The database and
 * GitHub are the test's.
 */

const ORGANIZATION_NAME: string = "acme";
const REPOSITORY_NAME: string = "checkout";
const INSTALLATION_ID: string = "42424242";
const PULL_REQUEST_NUMBER: number = 42;
const HEAD_SHA: string = "0f1e2d3c4b5a69788796a5b4c3d2e1f009887766";
const MERGE_COMMIT_SHA: string = "8a7b6c5d4e3f201918171615141312111009a8b7";
const MERGED_AT: string = "2026-12-03T10:15:00Z";
const NOW: Date = new Date("2026-12-03T10:15:30.000Z");

let findRepositories: SpyInstance<typeof CodeRepositoryService.findBy>;
let isBound: SpyInstance<
  typeof GitHubInstallationBinding.isRepositoryInstallationBound
>;
let findPullRequests: SpyInstance<typeof AIAgentTaskPullRequestService.findBy>;
let updatePullRequest: SpyInstance<
  typeof AIAgentTaskPullRequestService.updateOneById
>;
let getToken: SpyInstance<typeof GitHubUtil.getInstallationAccessToken>;
let getCheckRuns: SpyInstance<
  typeof GitHubUtil.getCheckRunsConclusionWithToken
>;
let record: SpyInstance<typeof FixPullRequestRead.record>;
let markReceived: SpyInstance<typeof GitHubPullRequestDeliveries.markReceived>;
let pullRequestDeliveriesArrive: SpyInstance<
  typeof GitHubPullRequestDeliveries.hasReceived
>;
let markCheckSuiteReceived: SpyInstance<
  typeof GitHubCheckSuiteDeliveries.markReceived
>;

function repository(projectId: string): CodeRepository {
  const made: CodeRepository = new CodeRepository();
  made.id = ObjectID.generate();
  made.projectId = new ObjectID(projectId);
  made.gitHubAppInstallationId = INSTALLATION_ID;
  return made;
}

function openRow(): AIAgentTaskPullRequest {
  const row: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
  row.id = ObjectID.generate();
  row.projectId = ObjectID.generate();
  row.aiRunId = ObjectID.generate();
  row.pullRequestNumber = PULL_REQUEST_NUMBER;
  row.ciStatus = FixPullRequestCiStatus.Pending;
  return row;
}

function payload(data: {
  action: string;
  merged?: boolean;
  headSha?: unknown;
  state?: string;
}): JSONObject {
  return {
    action: data.action,
    repository: { full_name: `${ORGANIZATION_NAME}/${REPOSITORY_NAME}` },
    installation: { id: Number(INSTALLATION_ID) },
    sender: { login: "octo-dev", type: "User" },
    pull_request: {
      number: PULL_REQUEST_NUMBER,
      state: data.state || (data.action === "closed" ? "closed" : "open"),
      merged: data.merged === true,
      merged_at: data.merged === true ? MERGED_AT : null,
      merge_commit_sha: data.merged === true ? MERGE_COMMIT_SHA : null,
      head: {
        sha: data.headSha === undefined ? HEAD_SHA : data.headSha,
        ref: "oneuptime/fix-checkout-retry",
      },
    } as JSONObject,
  };
}

function ci(conclusion: FixPullRequestCiStatus): GitHubCheckRunsSummary {
  return { conclusion, total: 3, completed: 3, failed: 0, pending: 0 };
}

let rows: Array<AIAgentTaskPullRequest>;

beforeEach(() => {
  rows = [openRow()];

  jest.spyOn(logger, "warn").mockImplementation((): void => {});
  jest.spyOn(logger, "debug").mockImplementation((): void => {});
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

  findRepositories = jest
    .spyOn(CodeRepositoryService, "findBy")
    .mockResolvedValue([repository("10000000-0000-4000-8000-0000000000aa")]);
  isBound = jest
    .spyOn(GitHubInstallationBinding, "isRepositoryInstallationBound")
    .mockResolvedValue(true);
  findPullRequests = jest
    .spyOn(AIAgentTaskPullRequestService, "findBy")
    .mockImplementation(async () => {
      return rows;
    });
  updatePullRequest = jest
    .spyOn(AIAgentTaskPullRequestService, "updateOneById")
    .mockResolvedValue(undefined as never);
  getToken = jest
    .spyOn(GitHubUtil, "getInstallationAccessToken")
    .mockResolvedValue({
      token: "ghs_test",
      expiresAt: OneUptimeDate.addRemoveHours(NOW, 1),
    } as GitHubInstallationToken);
  getCheckRuns = jest
    .spyOn(GitHubUtil, "getCheckRunsConclusionWithToken")
    .mockResolvedValue(ci(FixPullRequestCiStatus.Green));
  record = jest
    .spyOn(FixPullRequestRead, "record")
    .mockResolvedValue(undefined);
  markReceived = jest
    .spyOn(GitHubPullRequestDeliveries, "markReceived")
    .mockResolvedValue(undefined);
  pullRequestDeliveriesArrive = jest
    .spyOn(GitHubPullRequestDeliveries, "hasReceived")
    .mockResolvedValue(true);
  markCheckSuiteReceived = jest
    .spyOn(GitHubCheckSuiteDeliveries, "markReceived")
    .mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GitHubFixPullRequestEvents.onPullRequestEvent", () => {
  test.each(["opened", "reopened", "edited", "labeled", "review_requested"])(
    "a pull_request %s event is none of its: nothing is looked up",
    async (action: string) => {
      expect(
        await GitHubFixPullRequestEvents.onPullRequestEvent(
          payload({ action }),
        ),
      ).toBe(GitHubFixPullRequestOutcome.NotTracked);
      expect(findRepositories).not.toHaveBeenCalled();
      expect(getToken).not.toHaveBeenCalled();
    },
  );

  test.each(["opened", "closed", "synchronize", "labeled"])(
    "a pull_request %s delivery says the installation's deliveries reach this server",
    async (action: string) => {
      await GitHubFixPullRequestEvents.onPullRequestEvent(payload({ action }));

      expect(markReceived).toHaveBeenCalledTimes(1);
      expect(markReceived).toHaveBeenCalledWith(INSTALLATION_ID);
    },
  );

  test("a delivery that names no installation says nothing of one", async () => {
    const delivery: JSONObject = payload({ action: "opened" });
    delete delivery["installation"];

    await GitHubFixPullRequestEvents.onPullRequestEvent(delivery);

    expect(markReceived).not.toHaveBeenCalled();
  });

  test("a delivery without its repository, installation or number is none of its", async () => {
    for (const key of ["repository", "installation", "pull_request"]) {
      const broken: JSONObject = payload({ action: "closed", merged: true });
      delete broken[key];

      expect(await GitHubFixPullRequestEvents.onPullRequestEvent(broken)).toBe(
        GitHubFixPullRequestOutcome.NotTracked,
      );
    }

    expect(findRepositories).not.toHaveBeenCalled();
  });

  test("looks for the pull request only in the repository connected through the delivery's installation, on GitHub", async () => {
    await GitHubFixPullRequestEvents.onPullRequestEvent(
      payload({ action: "closed", merged: true }),
    );

    expect(findRepositories).toHaveBeenCalledTimes(1);
    expect(findRepositories.mock.calls[0]![0].query).toEqual({
      organizationName: ORGANIZATION_NAME,
      repositoryName: REPOSITORY_NAME,
      repositoryHostedAt: CodeRepositoryType.GitHub,
      gitHubAppInstallationId: INSTALLATION_ID,
    });
    expect(findPullRequests.mock.calls[0]![0].query).toEqual({
      codeRepositoryId: expect.any(ObjectID),
      pullRequestNumber: PULL_REQUEST_NUMBER,
      pullRequestState: PullRequestState.Open,
    });
  });

  test("a repository whose project does not own the installation is passed by: nothing is read or written", async () => {
    isBound.mockResolvedValue(false);

    expect(
      await GitHubFixPullRequestEvents.onPullRequestEvent(
        payload({ action: "closed", merged: true }),
      ),
    ).toBe(GitHubFixPullRequestOutcome.NoFixPullRequest);
    expect(findPullRequests).not.toHaveBeenCalled();
    expect(getToken).not.toHaveBeenCalled();
    expect(record).not.toHaveBeenCalled();
  });

  test("a pull request that is not the AI agent's open one costs no GitHub call", async () => {
    rows = [];

    expect(
      await GitHubFixPullRequestEvents.onPullRequestEvent(
        payload({ action: "closed", merged: true }),
      ),
    ).toBe(GitHubFixPullRequestOutcome.NoFixPullRequest);
    expect(getToken).not.toHaveBeenCalled();
    expect(record).not.toHaveBeenCalled();
  });

  test("merged: recorded from the payload, with the merge commit and time, and the CI on the head commit read once", async () => {
    expect(
      await GitHubFixPullRequestEvents.onPullRequestEvent(
        payload({ action: "closed", merged: true }),
      ),
    ).toBe(GitHubFixPullRequestOutcome.Closed);

    expect(record).toHaveBeenCalledTimes(1);
    const recorded: Parameters<typeof FixPullRequestRead.record>[0] =
      record.mock.calls[0]![0];
    expect(recorded.pullRequest).toBe(rows[0]);
    expect(recorded.state).toBe(PullRequestState.Merged);
    expect(recorded.mergeCommitSha).toBe(MERGE_COMMIT_SHA);
    expect(recorded.mergedAt).toEqual(new Date(MERGED_AT));
    expect(recorded.ci).toEqual(ci(FixPullRequestCiStatus.Green));
    // Left Open no more: the sweep never reads it again.
    expect(recorded.nextReadAt).toBeUndefined();

    // By the commit, which outlives a branch deleted with the merge.
    expect(getCheckRuns).toHaveBeenCalledTimes(1);
    expect(getCheckRuns.mock.calls[0]![0]).toEqual({
      token: "ghs_test",
      organizationName: ORGANIZATION_NAME,
      repositoryName: REPOSITORY_NAME,
      headRefName: HEAD_SHA,
    });

    // One token, for that repository, that reads checks and nothing more.
    expect(getToken).toHaveBeenCalledTimes(1);
    expect(getToken.mock.calls[0]).toEqual([
      INSTALLATION_ID,
      {
        permissions: { checks: "read", metadata: "read" },
        repositories: [REPOSITORY_NAME],
      },
    ]);
  });

  test("closed without merging: recorded as closed", async () => {
    expect(
      await GitHubFixPullRequestEvents.onPullRequestEvent(
        payload({ action: "closed" }),
      ),
    ).toBe(GitHubFixPullRequestOutcome.Closed);

    expect(record.mock.calls[0]![0].state).toBe(PullRequestState.Closed);
    expect(record.mock.calls[0]![0].mergeCommitSha).toBeUndefined();
  });

  test("every open row of the pull request is recorded, the CI read once for all of them", async () => {
    rows = [openRow(), openRow()];

    await GitHubFixPullRequestEvents.onPullRequestEvent(
      payload({ action: "closed", merged: true }),
    );

    expect(record).toHaveBeenCalledTimes(2);
    expect(getToken).toHaveBeenCalledTimes(1);
    expect(getCheckRuns).toHaveBeenCalledTimes(1);
  });

  test.each([
    ["GitHub refuses the token", "token"],
    ["the check runs cannot be read", "check runs"],
  ])(
    "%s: the state is recorded all the same, its CI as last read",
    async (_name: string, failing: string) => {
      if (failing === "token") {
        getToken.mockRejectedValue(new Error("403 installation suspended"));
      } else {
        getCheckRuns.mockRejectedValue(new Error("502 Bad Gateway"));
      }

      expect(
        await GitHubFixPullRequestEvents.onPullRequestEvent(
          payload({ action: "closed", merged: true }),
        ),
      ).toBe(GitHubFixPullRequestOutcome.Closed);
      expect(record.mock.calls[0]![0].state).toBe(PullRequestState.Merged);
      expect(record.mock.calls[0]![0].ci).toBeNull();
    },
  );

  test.each([
    undefined,
    null,
    "",
    "main",
    "0F1E2D3C4B5A69788796A5B4C3D2E1F009887766",
  ])(
    "a head commit that is no commit SHA (%p): no CI is asked for",
    async (headSha: unknown) => {
      const delivery: JSONObject = payload({ action: "closed", merged: true });
      ((delivery["pull_request"] as JSONObject)["head"] as JSONObject)["sha"] =
        headSha as string;

      await GitHubFixPullRequestEvents.onPullRequestEvent(delivery);

      expect(getToken).not.toHaveBeenCalled();
      expect(record.mock.calls[0]![0].ci).toBeNull();
    },
  );

  test("closed, yet the payload says open: nothing is recorded", async () => {
    expect(
      await GitHubFixPullRequestEvents.onPullRequestEvent(
        payload({ action: "closed", state: "open" }),
      ),
    ).toBe(GitHubFixPullRequestOutcome.NoFixPullRequest);
    expect(record).not.toHaveBeenCalled();
  });

  test("new commits: each open row is due for a read now, and GitHub is not called", async () => {
    rows = [openRow(), openRow()];

    expect(
      await GitHubFixPullRequestEvents.onPullRequestEvent(
        payload({ action: "synchronize" }),
      ),
    ).toBe(GitHubFixPullRequestOutcome.DueForRead);

    expect(updatePullRequest).toHaveBeenCalledTimes(2);
    for (const [index, row] of rows.entries()) {
      expect(updatePullRequest.mock.calls[index]![0]).toEqual({
        id: row.id,
        data: { nextSyncAt: NOW },
        props: { isRoot: true },
      });
    }
    expect(getToken).not.toHaveBeenCalled();
    expect(record).not.toHaveBeenCalled();
  });

  test("a failure to write the rows is thrown, for the caller to log", async () => {
    updatePullRequest.mockRejectedValue(new Error("database is down"));

    await expect(
      GitHubFixPullRequestEvents.onPullRequestEvent(
        payload({ action: "synchronize" }),
      ),
    ).rejects.toThrow("database is down");
  });
});

/*
 * GitHub's check suite webhook (#12612): a check suite completed on a
 * commit. An open pull request of the AI agent's whose head is that commit
 * has its CI read once, by the commit, and recorded, and is read again a day
 * later. The sweep read one whose CI was running on every run, for up to
 * six hours.
 */
describe("GitHubFixPullRequestEvents.onCheckSuiteEvent", () => {
  // A pull request as GitHub lists it on a check suite.
  function listed(number: number, headSha: string = HEAD_SHA): JSONObject {
    return {
      number,
      head: { ref: "oneuptime/fix-checkout-retry", sha: headSha },
      base: { ref: "main", sha: MERGE_COMMIT_SHA },
    };
  }

  function checkSuitePayload(
    data: {
      action?: string;
      pullRequests?: Array<JSONObject | null>;
    } = {},
  ): JSONObject {
    return {
      action: data.action || "completed",
      repository: { full_name: `${ORGANIZATION_NAME}/${REPOSITORY_NAME}` },
      installation: { id: Number(INSTALLATION_ID) },
      sender: { login: "github-actions[bot]", type: "Bot" },
      check_suite: {
        id: 5005,
        head_sha: HEAD_SHA,
        head_branch: "oneuptime/fix-checkout-retry",
        status: "completed",
        conclusion: "success",
        pull_requests: data.pullRequests || [listed(PULL_REQUEST_NUMBER)],
      } as JSONObject,
    };
  }

  const READ_A_DAY_LATER: Date = OneUptimeDate.addRemoveMinutes(
    NOW,
    GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
  );

  test.each(["requested", "rerequested"])(
    "a check suite %s says nothing of CI that finished: nothing is looked up, and it is no completed one's delivery",
    async (action: string) => {
      expect(
        await GitHubFixPullRequestEvents.onCheckSuiteEvent(
          checkSuitePayload({ action }),
        ),
      ).toBe(GitHubFixPullRequestOutcome.NotTracked);
      expect(markCheckSuiteReceived).not.toHaveBeenCalled();
      expect(findRepositories).not.toHaveBeenCalled();
      expect(getToken).not.toHaveBeenCalled();
    },
  );

  test("a completed one says the installation's check suite deliveries reach this server, on a commit with no pull request too", async () => {
    await GitHubFixPullRequestEvents.onCheckSuiteEvent(
      checkSuitePayload({ pullRequests: [] }),
    );

    expect(markCheckSuiteReceived).toHaveBeenCalledTimes(1);
    expect(markCheckSuiteReceived).toHaveBeenCalledWith(INSTALLATION_ID);
    // No pull request delivery.
    expect(markReceived).not.toHaveBeenCalled();
  });

  test("a delivery that names no installation says nothing of one, and is none of its", async () => {
    const delivery: JSONObject = checkSuitePayload();
    delete delivery["installation"];

    expect(await GitHubFixPullRequestEvents.onCheckSuiteEvent(delivery)).toBe(
      GitHubFixPullRequestOutcome.NotTracked,
    );
    expect(markCheckSuiteReceived).not.toHaveBeenCalled();
    expect(findRepositories).not.toHaveBeenCalled();
  });

  test("a delivery without its repository or check suite is none of its", async () => {
    for (const key of ["repository", "check_suite"]) {
      const broken: JSONObject = checkSuitePayload();
      delete broken[key];

      expect(await GitHubFixPullRequestEvents.onCheckSuiteEvent(broken)).toBe(
        GitHubFixPullRequestOutcome.NotTracked,
      );
    }

    expect(findRepositories).not.toHaveBeenCalled();
  });

  test.each([
    undefined,
    null,
    "",
    "main",
    "0F1E2D3C4B5A69788796A5B4C3D2E1F009887766",
  ])(
    "a head commit that is no commit SHA (%p): nothing is looked up",
    async (headSha: unknown) => {
      const delivery: JSONObject = checkSuitePayload();
      (delivery["check_suite"] as JSONObject)["head_sha"] = headSha as string;

      expect(await GitHubFixPullRequestEvents.onCheckSuiteEvent(delivery)).toBe(
        GitHubFixPullRequestOutcome.NotTracked,
      );
      expect(findRepositories).not.toHaveBeenCalled();
      expect(getToken).not.toHaveBeenCalled();
    },
  );

  test.each([
    ["no pull request (a branch without one, or a fork's)", []],
    [
      "a pull request whose head has moved on",
      [listed(PULL_REQUEST_NUMBER, MERGE_COMMIT_SHA)],
    ],
    [
      "entries that are no pull request",
      [
        null,
        { head: { sha: HEAD_SHA } },
        { number: "42", head: { sha: HEAD_SHA } },
      ],
    ],
  ])(
    "a check suite on the head of %s: nothing is looked up",
    async (_name: string, pullRequests: Array<JSONObject | null>) => {
      expect(
        await GitHubFixPullRequestEvents.onCheckSuiteEvent(
          checkSuitePayload({ pullRequests }),
        ),
      ).toBe(GitHubFixPullRequestOutcome.NotTracked);
      expect(findRepositories).not.toHaveBeenCalled();
      expect(getToken).not.toHaveBeenCalled();
    },
  );

  test("looks for the pull request only in the repository connected through the delivery's installation, on GitHub", async () => {
    await GitHubFixPullRequestEvents.onCheckSuiteEvent(checkSuitePayload());

    expect(findRepositories).toHaveBeenCalledTimes(1);
    expect(findRepositories.mock.calls[0]![0].query).toEqual({
      organizationName: ORGANIZATION_NAME,
      repositoryName: REPOSITORY_NAME,
      repositoryHostedAt: CodeRepositoryType.GitHub,
      gitHubAppInstallationId: INSTALLATION_ID,
    });
    expect(findPullRequests.mock.calls[0]![0].query).toEqual({
      codeRepositoryId: expect.any(ObjectID),
      pullRequestNumber: PULL_REQUEST_NUMBER,
      pullRequestState: PullRequestState.Open,
    });
  });

  test("a repository whose project does not own the installation is passed by: nothing is read or written", async () => {
    isBound.mockResolvedValue(false);

    expect(
      await GitHubFixPullRequestEvents.onCheckSuiteEvent(checkSuitePayload()),
    ).toBe(GitHubFixPullRequestOutcome.NoFixPullRequest);
    expect(findPullRequests).not.toHaveBeenCalled();
    expect(getToken).not.toHaveBeenCalled();
    expect(record).not.toHaveBeenCalled();
  });

  test("a pull request that is not the AI agent's open one costs no GitHub call", async () => {
    rows = [];

    expect(
      await GitHubFixPullRequestEvents.onCheckSuiteEvent(checkSuitePayload()),
    ).toBe(GitHubFixPullRequestOutcome.NoFixPullRequest);
    expect(getToken).not.toHaveBeenCalled();
    expect(record).not.toHaveBeenCalled();
  });

  test("on the head of the AI agent's open one: its CI is read once, by the commit, and recorded, and it is read again a day later", async () => {
    getCheckRuns.mockResolvedValue(ci(FixPullRequestCiStatus.Red));

    expect(
      await GitHubFixPullRequestEvents.onCheckSuiteEvent(checkSuitePayload()),
    ).toBe(GitHubFixPullRequestOutcome.CiRead);

    expect(record).toHaveBeenCalledTimes(1);
    const recorded: Parameters<typeof FixPullRequestRead.record>[0] =
      record.mock.calls[0]![0];
    expect(recorded.pullRequest).toBe(rows[0]);
    // Open: the pull request webhook says when it merges or closes.
    expect(recorded.state).toBe(PullRequestState.Open);
    expect(recorded.mergeCommitSha).toBeUndefined();
    expect(recorded.ci).toEqual(ci(FixPullRequestCiStatus.Red));
    expect(recorded.nextReadAt).toEqual(READ_A_DAY_LATER);
    expect(recorded.label).toBe(
      `${ORGANIZATION_NAME}/${REPOSITORY_NAME}#${PULL_REQUEST_NUMBER}`,
    );

    expect(getCheckRuns).toHaveBeenCalledTimes(1);
    expect(getCheckRuns.mock.calls[0]![0]).toEqual({
      token: "ghs_test",
      organizationName: ORGANIZATION_NAME,
      repositoryName: REPOSITORY_NAME,
      headRefName: HEAD_SHA,
    });
    expect(getToken).toHaveBeenCalledTimes(1);
    expect(getToken.mock.calls[0]).toEqual([
      INSTALLATION_ID,
      {
        permissions: { checks: "read", metadata: "read" },
        repositories: [REPOSITORY_NAME],
      },
    ]);
    expect(updatePullRequest).not.toHaveBeenCalled();
  });

  test("CI still running in another check suite is recorded so, and read again when that one completes", async () => {
    getCheckRuns
      .mockResolvedValueOnce({
        conclusion: FixPullRequestCiStatus.Pending,
        total: 3,
        completed: 2,
        failed: 0,
        pending: 1,
      })
      .mockResolvedValueOnce(ci(FixPullRequestCiStatus.Green));

    await GitHubFixPullRequestEvents.onCheckSuiteEvent(checkSuitePayload());
    await GitHubFixPullRequestEvents.onCheckSuiteEvent(checkSuitePayload());

    expect(record).toHaveBeenCalledTimes(2);
    expect(record.mock.calls[0]![0].ci?.conclusion).toBe(
      FixPullRequestCiStatus.Pending,
    );
    expect(record.mock.calls[1]![0].ci?.conclusion).toBe(
      FixPullRequestCiStatus.Green,
    );
    expect(record.mock.calls[0]![0].nextReadAt).toEqual(READ_A_DAY_LATER);
    expect(record.mock.calls[1]![0].nextReadAt).toEqual(READ_A_DAY_LATER);
  });

  test("an installation whose pull request deliveries do not reach this server: recorded, and left for the sweep, which reads it every run for its state", async () => {
    pullRequestDeliveriesArrive.mockResolvedValue(false);

    expect(
      await GitHubFixPullRequestEvents.onCheckSuiteEvent(checkSuitePayload()),
    ).toBe(GitHubFixPullRequestOutcome.CiRead);
    expect(record.mock.calls[0]![0].ci).toEqual(
      ci(FixPullRequestCiStatus.Green),
    );
    expect(record.mock.calls[0]![0].nextReadAt).toBeUndefined();
  });

  test("every open row of each pull request at the commit is recorded, the CI read once for all of them", async () => {
    rows = [openRow(), openRow()];

    await GitHubFixPullRequestEvents.onCheckSuiteEvent(
      checkSuitePayload({
        pullRequests: [listed(PULL_REQUEST_NUMBER), listed(43)],
      }),
    );

    expect(findPullRequests).toHaveBeenCalledTimes(2);
    expect(findPullRequests.mock.calls[1]![0].query).toEqual({
      codeRepositoryId: expect.any(ObjectID),
      pullRequestNumber: 43,
      pullRequestState: PullRequestState.Open,
    });
    expect(record).toHaveBeenCalledTimes(4);
    expect(getToken).toHaveBeenCalledTimes(1);
    expect(getCheckRuns).toHaveBeenCalledTimes(1);
    expect(pullRequestDeliveriesArrive).toHaveBeenCalledTimes(1);
  });

  test("a pull request listed twice is looked up once, and no more than ten at one commit", async () => {
    await GitHubFixPullRequestEvents.onCheckSuiteEvent(
      checkSuitePayload({
        pullRequests: [
          listed(PULL_REQUEST_NUMBER),
          listed(PULL_REQUEST_NUMBER),
        ],
      }),
    );

    expect(findPullRequests).toHaveBeenCalledTimes(1);

    findPullRequests.mockClear();

    await GitHubFixPullRequestEvents.onCheckSuiteEvent(
      checkSuitePayload({
        pullRequests: Array.from(
          { length: 25 },
          (_: unknown, index: number) => {
            return listed(100 + index);
          },
        ),
      }),
    );

    expect(findPullRequests).toHaveBeenCalledTimes(10);
  });

  test.each([
    ["GitHub refuses the token", "token"],
    ["the check runs cannot be read", "check runs"],
  ])(
    "%s: each open row is due for the next sweep's read, and nothing is recorded",
    async (_name: string, failing: string) => {
      rows = [openRow(), openRow()];

      if (failing === "token") {
        getToken.mockRejectedValue(new Error("403 installation suspended"));
      } else {
        getCheckRuns.mockRejectedValue(new Error("502 Bad Gateway"));
      }

      expect(
        await GitHubFixPullRequestEvents.onCheckSuiteEvent(checkSuitePayload()),
      ).toBe(GitHubFixPullRequestOutcome.DueForRead);
      expect(record).not.toHaveBeenCalled();
      expect(updatePullRequest).toHaveBeenCalledTimes(2);
      for (const [index, row] of rows.entries()) {
        expect(updatePullRequest.mock.calls[index]![0]).toEqual({
          id: row.id,
          data: { nextSyncAt: NOW },
          props: { isRoot: true },
        });
      }
      expect(logger.warn).toHaveBeenCalledWith(
        expect.stringContaining(
          `${ORGANIZATION_NAME}/${REPOSITORY_NAME}#${PULL_REQUEST_NUMBER} as its check suite completed; the next sweep reads it`,
        ),
      );
    },
  );

  test("a failure to write the rows is thrown, for the caller to log", async () => {
    record.mockRejectedValue(new Error("database is down"));

    await expect(
      GitHubFixPullRequestEvents.onCheckSuiteEvent(checkSuitePayload()),
    ).rejects.toThrow("database is down");
  });
});
