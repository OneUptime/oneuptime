import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import AIAgentTaskPullRequestService from "../../../../Server/Services/AIAgentTaskPullRequestService";
import CodeRepositoryService from "../../../../Server/Services/CodeRepositoryService";
import FixPullRequestRead from "../../../../Server/Utils/AI/CodeFix/FixPullRequestRead";
import GitHubUtil, {
  GitHubCheckRunsSummary,
  GitHubInstallationToken,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubFixPullRequestEvents, {
  GitHubFixPullRequestOutcome,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubFixPullRequestEvents";
import GitHubInstallationBinding from "../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import GitHubPullRequestDeliveries from "../../../../Server/Utils/CodeRepository/GitHub/GitHubPullRequestDeliveries";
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
 * that owns it, are touched. The database and GitHub are the test's.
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
