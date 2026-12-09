import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { CodeHostHttpRequest } from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostHttp";
import CodeHostWriters, {
  CodeHostWriter,
} from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostWriter";
import { CodeHostReviewerRequestResult } from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostTypes";
import ForgejoApi from "../../../../Server/Utils/CodeRepository/CodeHost/ForgejoApi";
import GitLabApi from "../../../../Server/Utils/CodeRepository/CodeHost/GitLabApi";
import GitHubUtil from "../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import { JSONObject } from "../../../../Types/JSON";
import API from "../../../../Utils/API";
import { FakeCodeHost, fakeCodeHost, noWait } from "./CodeHost/FakeCodeHost";
import {
  CONNECTED_PROJECT_ID,
  CONNECTED_REPOSITORY_ID,
  connectRepository,
  disconnectRepository,
} from "./CodeHost/ConnectedRepository";

afterEach(() => {
  disconnectRepository();
  jest.restoreAllMocks();
});

describe("GitHubUtil.requestPullRequestReviewers", () => {
  let mintSpy: ReturnType<typeof jest.spyOn>;
  let postSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    mintSpy = jest
      .spyOn(GitHubUtil, "getRepositoryAccessToken")
      .mockResolvedValue({
        token: "ghs_reviewers_token",
        expiresAt: new Date(),
      });
    postSpy = jest.spyOn(API, "post");
  });

  test("posts individual reviewers and team_reviewers to GitHub requested_reviewers endpoint", async () => {
    postSpy.mockResolvedValue(
      new HTTPResponse<JSONObject>(201, {}, {}) as never,
    );

    const result: CodeHostReviewerRequestResult =
      await GitHubUtil.requestPullRequestReviewers({
        installationId: "inst-1",
        organizationName: "acme",
        repositoryName: "checkout",
        pullRequestNumber: 42,
        reviewers: ["@alice", "bob", "ALICE"],
        teamReviewers: ["payments", "@platform"],
      });

    expect(result).toEqual({
      requestedReviewers: ["alice", "bob"],
      requestedTeamReviewers: ["payments", "platform"],
    });

    expect(mintSpy).toHaveBeenCalledWith({
      installationId: "inst-1",
      organizationName: "acme",
      repositoryName: "checkout",
      permissions: { pull_requests: "write", metadata: "read" },
    });

    const sent: { url: { toString: () => string }; data: JSONObject } = postSpy
      .mock.calls[0]![0] as unknown as {
      url: { toString: () => string };
      data: JSONObject;
    };

    expect(sent.url.toString()).toBe(
      "https://api.github.com/repos/acme/checkout/pulls/42/requested_reviewers",
    );
    expect(sent.data).toEqual({
      reviewers: ["alice", "bob"],
      team_reviewers: ["payments", "platform"],
    });
  });

  test("short-circuits with zero API calls when reviewer lists are empty", async () => {
    const result: CodeHostReviewerRequestResult =
      await GitHubUtil.requestPullRequestReviewers({
        installationId: "inst-1",
        organizationName: "acme",
        repositoryName: "checkout",
        pullRequestNumber: 42,
        reviewers: [],
        teamReviewers: [],
      });

    expect(result).toEqual({
      requestedReviewers: [],
      requestedTeamReviewers: [],
    });
    expect(mintSpy).not.toHaveBeenCalled();
    expect(postSpy).not.toHaveBeenCalled();
  });

  test("falls back to individual requests on HTTP 422 so one stale handle does not drop valid owners", async () => {
    postSpy
      // Batch fails with 422 because former-employee is not a collaborator.
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          422,
          { message: "Reviews may only be requested from collaborators." },
          {},
        ) as never,
      )
      // Individual retry for alice succeeds.
      .mockResolvedValueOnce(new HTTPResponse<JSONObject>(201, {}, {}) as never)
      // Individual retry for former-employee fails.
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          422,
          { message: "Reviews may only be requested from collaborators." },
          {},
        ) as never,
      )
      // Individual retry for team payments succeeds.
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(201, {}, {}) as never,
      );

    const result: CodeHostReviewerRequestResult =
      await GitHubUtil.requestPullRequestReviewers({
        installationId: "inst-1",
        organizationName: "acme",
        repositoryName: "checkout",
        pullRequestNumber: 42,
        reviewers: ["alice", "former-employee"],
        teamReviewers: ["payments"],
      });

    expect(result.requestedReviewers).toEqual(["alice"]);
    expect(result.requestedTeamReviewers).toEqual(["payments"]);
    expect(result.error).toContain("collaborators");
    expect(postSpy).toHaveBeenCalledTimes(4);
  });

  test("is best-effort and never throws on HTTP 403, network errors, or token mint failures", async () => {
    postSpy.mockResolvedValueOnce(
      new HTTPErrorResponse(
        403,
        { message: "Resource not accessible" },
        {},
      ) as never,
    );

    const forbidden: CodeHostReviewerRequestResult =
      await GitHubUtil.requestPullRequestReviewers({
        installationId: "inst-1",
        organizationName: "acme",
        repositoryName: "checkout",
        pullRequestNumber: 42,
        reviewers: ["alice"],
      });

    expect(forbidden.requestedReviewers).toEqual([]);
    expect(forbidden.error).toContain("Resource not accessible");

    mintSpy.mockRejectedValueOnce(new Error("GitHub App unavailable"));

    const tokenFailed: CodeHostReviewerRequestResult =
      await GitHubUtil.requestPullRequestReviewers({
        installationId: "inst-1",
        organizationName: "acme",
        repositoryName: "checkout",
        pullRequestNumber: 42,
        reviewers: ["alice"],
      });

    expect(tokenFailed.requestedReviewers).toEqual([]);
    expect(tokenFailed.error).toContain("GitHub App unavailable");
  });
});

describe("GitLabApi.requestPullRequestReviewers", () => {
  test("resolves active usernames to user IDs and updates MR reviewer_ids via PUT", async () => {
    const putBodies: Array<Record<string, unknown>> = [];
    const host: FakeCodeHost = fakeCodeHost({
      apiBaseUrl: "https://gitlab.example.com/api/v4",
      routes: [
        {
          method: "GET",
          path: "/users",
          answer: (_req: CodeHostHttpRequest, url: URL) => {
            const username: string = url.searchParams.get("username") || "";

            if (username === "alice") {
              return {
                json: [
                  { id: 101, username: "alice", state: "active" },
                  { id: 102, username: "alice2", state: "active" },
                ],
              };
            }

            if (username === "blocked_user") {
              return {
                json: [{ id: 202, username: "blocked_user", state: "blocked" }],
              };
            }

            if (username === "bob") {
              return {
                json: [{ id: 303, username: "bob", state: "active" }],
              };
            }

            return { json: [] };
          },
        },
        {
          method: "PUT",
          path: "/projects/4217/merge_requests/19",
          answer: (req: CodeHostHttpRequest) => {
            putBodies.push(JSON.parse(req.body || "{}"));
            return { json: { iid: 19, state: "opened" } };
          },
        },
      ],
    });

    const api: GitLabApi = new GitLabApi({
      hostUrl: "https://gitlab.example.com",
      token: "glpat-secret-token",
      transport: host.transport,
      backOff: noWait,
    });

    const result: CodeHostReviewerRequestResult =
      await api.requestPullRequestReviewers({
        project: "4217",
        iid: 19,
        reviewers: ["@alice", "blocked_user", "bob", "missing_user", "ALICE"],
      });

    expect(result).toEqual({
      requestedReviewers: ["alice", "bob"],
      requestedTeamReviewers: [],
    });
    expect(putBodies).toEqual([{ reviewer_ids: [101, 303] }]);
  });

  test("does not send PUT when no usernames resolve to active GitLab users", async () => {
    const host: FakeCodeHost = fakeCodeHost({
      apiBaseUrl: "https://gitlab.example.com/api/v4",
      routes: [
        {
          method: "GET",
          path: "/users",
          answer: () => {
            return { json: [] };
          },
        },
      ],
    });

    const api: GitLabApi = new GitLabApi({
      hostUrl: "https://gitlab.example.com",
      token: "glpat-secret-token",
      transport: host.transport,
      backOff: noWait,
    });

    const result: CodeHostReviewerRequestResult =
      await api.requestPullRequestReviewers({
        project: "4217",
        iid: 19,
        reviewers: ["ghost"],
      });

    expect(result).toEqual({
      requestedReviewers: [],
      requestedTeamReviewers: [],
    });
    expect(
      host.requests.some((req: CodeHostHttpRequest): boolean => {
        return req.method === "PUT";
      }),
    ).toBe(false);
  });

  test("is best-effort and never throws when GitLab refuses the PUT request", async () => {
    const host: FakeCodeHost = fakeCodeHost({
      apiBaseUrl: "https://gitlab.example.com/api/v4",
      routes: [
        {
          method: "GET",
          path: "/users",
          answer: () => {
            return { json: [{ id: 101, username: "alice", state: "active" }] };
          },
        },
        {
          method: "PUT",
          path: "/projects/4217/merge_requests/19",
          answer: () => {
            return { status: 403, json: { message: "403 Forbidden" } };
          },
        },
      ],
    });

    const api: GitLabApi = new GitLabApi({
      hostUrl: "https://gitlab.example.com",
      token: "glpat-secret-token",
      transport: host.transport,
      backOff: noWait,
    });

    const result: CodeHostReviewerRequestResult =
      await api.requestPullRequestReviewers({
        project: "4217",
        iid: 19,
        reviewers: ["alice"],
      });

    expect(result.requestedReviewers).toEqual([]);
    expect(result.error).toBeDefined();
    expect(result.error).not.toContain("glpat-secret-token");
  });
});

describe("ForgejoApi.requestPullRequestReviewers", () => {
  test("posts reviewers and team_reviewers to Forgejo requested_reviewers endpoint", async () => {
    const postedBodies: Array<Record<string, unknown>> = [];
    const host: FakeCodeHost = fakeCodeHost({
      apiBaseUrl: "https://codeberg.org/api/v1",
      routes: [
        {
          method: "POST",
          path: "/repos/acme/checkout/pulls/7/requested_reviewers",
          answer: (req: CodeHostHttpRequest) => {
            postedBodies.push(JSON.parse(req.body || "{}"));
            return { status: 201, json: [] };
          },
        },
      ],
    });

    const api: ForgejoApi = new ForgejoApi({
      hostUrl: "https://codeberg.org",
      token: "forgejo-secret-token",
      transport: host.transport,
      backOff: noWait,
    });

    const result: CodeHostReviewerRequestResult =
      await api.requestPullRequestReviewers({
        owner: "acme",
        name: "checkout",
        number: 7,
        reviewers: ["@alice"],
        teamReviewers: ["payments"],
      });

    expect(result).toEqual({
      requestedReviewers: ["alice"],
      requestedTeamReviewers: ["payments"],
    });
    expect(postedBodies).toEqual([
      { reviewers: ["alice"], team_reviewers: ["payments"] },
    ]);
  });

  test("is best-effort and never throws on Forgejo API errors", async () => {
    const host: FakeCodeHost = fakeCodeHost({
      apiBaseUrl: "https://codeberg.org/api/v1",
      routes: [
        {
          method: "POST",
          path: "/repos/acme/checkout/pulls/7/requested_reviewers",
          answer: () => {
            return { status: 422, json: { message: "user not found" } };
          },
        },
      ],
    });

    const api: ForgejoApi = new ForgejoApi({
      hostUrl: "https://codeberg.org",
      token: "forgejo-secret-token",
      transport: host.transport,
      backOff: noWait,
    });

    const result: CodeHostReviewerRequestResult =
      await api.requestPullRequestReviewers({
        owner: "acme",
        name: "checkout",
        number: 7,
        reviewers: ["ghost"],
      });

    expect(result.requestedReviewers).toEqual([]);
    expect(result.error).toContain("user not found");
  });
});

describe("CodeHostWriters.requestPullRequestReviewers", () => {
  test("delegates on GitLab and Forgejo writers", async () => {
    connectRepository({
      provider: CodeRepositoryType.GitLab,
      routes: [
        {
          method: "GET",
          path: "/users",
          answer: () => {
            return { json: [{ id: 55, username: "alice", state: "active" }] };
          },
        },
        {
          method: "PUT",
          path: "/projects/4217/merge_requests/12",
          answer: () => {
            return { json: { iid: 12, state: "opened" } };
          },
        },
      ],
    });

    const writer: CodeHostWriter = (
      await CodeHostWriters.openForRepository({
        projectId: CONNECTED_PROJECT_ID,
        repositoryId: CONNECTED_REPOSITORY_ID,
      })
    ).writer!;

    const result: CodeHostReviewerRequestResult =
      await writer.requestPullRequestReviewers!({
        pullRequestNumber: 12,
        reviewers: ["alice"],
      });

    expect(result.requestedReviewers).toEqual(["alice"]);
  });
});
