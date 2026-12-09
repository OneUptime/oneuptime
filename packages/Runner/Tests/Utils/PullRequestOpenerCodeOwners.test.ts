import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  CodeHostHttpRequest,
  CodeHostHttpResponse,
  CodeHostTransport,
} from "Common/Server/Utils/CodeRepository/CodeHost/CodeHostHttp";
import { ResolvedCodeOwners } from "Common/Server/Utils/CodeRepository/CodeOwnersResolver";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import CodeRepositoryType from "Common/Types/CodeRepository/CodeRepositoryType";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/Utils/API";
import { RepositoryToken } from "../../Utils/BackendAPI";
import PullRequestCreator, {
  PullRequestResult,
} from "../../Utils/PullRequestCreator";
import PullRequestOpener from "../../Utils/PullRequestOpener";

const tempDirs: Array<string> = [];

function createTempRepo(files: Record<string, string>): string {
  const dir: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-codeowners-test-"),
  );
  tempDirs.push(dir);

  for (const [relativePath, content] of Object.entries(files)) {
    const fullPath: string = path.join(dir, relativePath);
    fs.mkdirSync(path.dirname(fullPath), { recursive: true });
    fs.writeFileSync(fullPath, content, "utf8");
  }

  return dir;
}

beforeEach(() => {
  jest.restoreAllMocks();
});

afterEach(() => {
  jest.restoreAllMocks();

  while (tempDirs.length > 0) {
    const dir: string | undefined = tempDirs.pop();

    if (dir && fs.existsSync(dir)) {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }
});

describe("PullRequestOpener.resolveLocalCodeOwners", () => {
  test("reads .github/CODEOWNERS from a local workspace and resolves reviewers + teams", () => {
    const repoDir: string = createTempRepo({
      ".github/CODEOWNERS":
        "/src/payments/ @acme/payments @alice @oneuptime[bot] ops@acme.com\n",
    });

    const resolved: ResolvedCodeOwners =
      PullRequestOpener.resolveLocalCodeOwners({
        repositoryPath: repoDir,
        changedFiles: ["src/payments/charge.ts"],
        provider: CodeRepositoryType.GitHub,
        organizationName: "acme",
      });

    expect(resolved.codeOwnersPath).toBe(".github/CODEOWNERS");
    expect(resolved.reviewers).toEqual(["alice"]);
    expect(resolved.teamReviewers).toEqual(["payments"]);
    expect(resolved.emails).toEqual(["ops@acme.com"]);
  });

  test("ignores a CODEOWNERS symlink that escapes the repository workspace", () => {
    const outsideDir: string = createTempRepo({
      "secret-owners": "* @outside-owner\n",
    });
    const repoDir: string = createTempRepo({});
    fs.symlinkSync(
      path.join(outsideDir, "secret-owners"),
      path.join(repoDir, "CODEOWNERS"),
    );

    const resolved: ResolvedCodeOwners =
      PullRequestOpener.resolveLocalCodeOwners({
        repositoryPath: repoDir,
        changedFiles: ["src/a.ts"],
        provider: CodeRepositoryType.GitHub,
      });

    expect(resolved.codeOwnersPath).toBeNull();
    expect(resolved.owners).toEqual([]);
  });

  test("degrades gracefully when repository has no CODEOWNERS file", () => {
    const repoDir: string = createTempRepo({
      "README.md": "hello",
    });

    const resolved: ResolvedCodeOwners =
      PullRequestOpener.resolveLocalCodeOwners({
        repositoryPath: repoDir,
        changedFiles: ["src/a.ts"],
        provider: CodeRepositoryType.GitHub,
      });

    expect(resolved.codeOwnersPath).toBeNull();
    expect(resolved.reviewers).toEqual([]);
  });
});

describe("PullRequestOpener auto-requesting CODEOWNERS reviewers", () => {
  test("requests GitHub reviewers and team_reviewers after opening PR, filtering out PR author and bots", async () => {
    const repoDir: string = createTempRepo({
      ".github/CODEOWNERS":
        "/src/ @acme/payments @alice @pr-author @oneuptime[bot]\n",
    });

    const postSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          201,
          {
            id: 901,
            number: 15,
            url: "https://api.github.com/repos/acme/checkout/pulls/15",
            html_url: "https://github.com/acme/checkout/pull/15",
            state: "open",
            title: "fix: null guard",
            user: { login: "pr-author" },
          },
          {},
        ) as never,
      )
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(201, {}, {}) as never,
      );

    const token: RepositoryToken = {
      token: "ghs_runner_token",
      expiresAt: new Date(Date.now() + 60_000),
      repositoryUrl: "https://github.com/acme/checkout",
      organizationName: "acme",
      repositoryName: "checkout",
    };

    const result: PullRequestResult = await new PullRequestOpener().open({
      token,
      baseBranch: "main",
      headBranch: "oneuptime-fix-12345678",
      title: "fix: null guard",
      body: "## Fix",
      repositoryPath: repoDir,
      changedFiles: ["src/cart.ts"],
    });

    expect(result.number).toBe(15);
    expect(postSpy).toHaveBeenCalledTimes(2);

    const reviewerCall: { url: { toString: () => string }; data: JSONObject } =
      postSpy.mock.calls[1]![0] as unknown as {
        url: { toString: () => string };
        data: JSONObject;
      };

    expect(reviewerCall.url.toString()).toBe(
      "https://api.github.com/repos/acme/checkout/pulls/15/requested_reviewers",
    );
    expect(reviewerCall.data).toEqual({
      reviewers: ["alice"],
      team_reviewers: ["payments"],
    });
  });

  test("does not fail GitHub PR creation if reviewer request fails or throws", async () => {
    const repoDir: string = createTempRepo({
      ".github/CODEOWNERS": "* @alice\n",
    });

    jest
      .spyOn(API, "post")
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          201,
          {
            id: 902,
            number: 16,
            url: "https://api.github.com/repos/acme/checkout/pulls/16",
            html_url: "https://github.com/acme/checkout/pull/16",
            state: "open",
            title: "fix: null guard",
          },
          {},
        ) as never,
      )
      .mockRejectedValueOnce(new Error("network timeout"));

    const token: RepositoryToken = {
      token: "ghs_runner_token",
      expiresAt: new Date(Date.now() + 60_000),
      repositoryUrl: "https://github.com/acme/checkout",
      organizationName: "acme",
      repositoryName: "checkout",
    };

    const result: PullRequestResult = await new PullRequestOpener().open({
      token,
      baseBranch: "main",
      headBranch: "oneuptime-fix-12345678",
      title: "fix: null guard",
      body: "## Fix",
      repositoryPath: repoDir,
      changedFiles: ["src/cart.ts"],
    });

    expect(result.number).toBe(16);
    expect(result.htmlUrl).toBe("https://github.com/acme/checkout/pull/16");
  });

  test("skips reviewer requests when autoRequestReviewers is false", async () => {
    const repoDir: string = createTempRepo({
      ".github/CODEOWNERS": "* @alice\n",
    });

    const postSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          201,
          {
            id: 903,
            number: 17,
            url: "https://api.github.com/repos/acme/checkout/pulls/17",
            html_url: "https://github.com/acme/checkout/pull/17",
            state: "open",
            title: "fix: null guard",
          },
          {},
        ) as never,
      );

    const token: RepositoryToken = {
      token: "ghs_runner_token",
      expiresAt: new Date(Date.now() + 60_000),
      repositoryUrl: "https://github.com/acme/checkout",
      organizationName: "acme",
      repositoryName: "checkout",
    };

    const result: PullRequestResult = await new PullRequestOpener().open({
      token,
      baseBranch: "main",
      headBranch: "oneuptime-fix-12345678",
      title: "fix: null guard",
      body: "## Fix",
      repositoryPath: repoDir,
      changedFiles: ["src/cart.ts"],
      autoRequestReviewers: false,
    });

    expect(result.number).toBe(17);
    expect(postSpy).toHaveBeenCalledTimes(1);
  });

  test("requests GitLab MR reviewers via PUT reviewer_ids and excludes connection user", async () => {
    const repoDir: string = createTempRepo({
      ".gitlab/CODEOWNERS": "/src/ @gitlab-bot @alice @acme/backend\n",
    });

    const requests: Array<CodeHostHttpRequest> = [];
    const transport: CodeHostTransport = async (
      request: CodeHostHttpRequest,
    ): Promise<CodeHostHttpResponse> => {
      requests.push(request);
      const url: URL = new URL(request.url);

      if (
        request.method === "POST" &&
        url.pathname === "/api/v4/projects/4217/merge_requests"
      ) {
        return {
          statusCode: 201,
          bodyText: JSON.stringify({
            id: 500,
            iid: 21,
            state: "opened",
            web_url:
              "https://gitlab.example.com/acme/checkout/-/merge_requests/21",
          }),
          bodyJson: {
            id: 500,
            iid: 21,
            state: "opened",
            web_url:
              "https://gitlab.example.com/acme/checkout/-/merge_requests/21",
          },
          headers: {},
        };
      }

      if (request.method === "GET" && url.pathname === "/api/v4/users") {
        if (url.searchParams.get("username") === "alice") {
          const payload: Array<Record<string, unknown>> = [
            { id: 88, username: "alice", state: "active" },
          ];
          return {
            statusCode: 200,
            bodyText: JSON.stringify(payload),
            bodyJson: payload,
            headers: {},
          };
        }

        return {
          statusCode: 200,
          bodyText: "[]",
          bodyJson: [],
          headers: {},
        };
      }

      if (
        request.method === "PUT" &&
        url.pathname === "/api/v4/projects/4217/merge_requests/21"
      ) {
        return {
          statusCode: 200,
          bodyText: JSON.stringify({ iid: 21, state: "opened" }),
          bodyJson: { iid: 21, state: "opened" },
          headers: {},
        };
      }

      return {
        statusCode: 404,
        bodyText: '{"message":"not found"}',
        bodyJson: { message: "not found" },
        headers: {},
      };
    };

    const token: RepositoryToken = {
      token: "glpat-runner-token",
      expiresAt: new Date(Date.now() + 60_000),
      repositoryUrl: "https://gitlab.example.com/acme/checkout",
      organizationName: "acme",
      repositoryName: "checkout",
      codeHost: {
        type: CodeRepositoryType.GitLab,
        hostUrl: "https://gitlab.example.com",
        apiUrl: "https://gitlab.example.com/api/v4",
        webUrl: "https://gitlab.example.com/acme/checkout",
        projectId: "4217",
        username: "gitlab-bot",
        hasPullRequests: true,
      },
    };

    const result: PullRequestResult = await new PullRequestOpener(
      undefined,
      transport,
    ).open({
      token,
      baseBranch: "main",
      headBranch: "oneuptime-fix-12345678",
      title: "fix: null guard",
      body: "## Fix",
      repositoryPath: repoDir,
      changedFiles: ["src/cart.ts"],
    });

    expect(result.number).toBe(21);

    const putReq: CodeHostHttpRequest | undefined = requests.find(
      (req: CodeHostHttpRequest): boolean => {
        return req.method === "PUT";
      },
    );

    expect(putReq).toBeDefined();
    expect(JSON.parse(putReq!.body || "{}")).toEqual({ reviewer_ids: [88] });
  });

  test("PullRequestCreator.requestReviewers handles team-only requests, empty no-op, and 422 individual fallback", async () => {
    const postSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(201, {}, {}) as never,
      );

    const creator: PullRequestCreator = new PullRequestCreator();

    // Empty lists do zero API calls.
    await creator.requestReviewers("tok", "acme", "checkout", 7, [], []);
    expect(postSpy).not.toHaveBeenCalled();

    // Team-only request sends only team_reviewers.
    await creator.requestReviewers(
      "tok",
      "acme",
      "checkout",
      7,
      [],
      ["payments"],
    );
    expect(postSpy).toHaveBeenCalledTimes(1);
    expect(
      (postSpy.mock.calls[0]![0] as unknown as { data: JSONObject }).data,
    ).toEqual({
      team_reviewers: ["payments"],
    });

    postSpy.mockReset();
    postSpy
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          422,
          { message: "Validation Failed" },
          {},
        ) as never,
      )
      .mockResolvedValueOnce(new HTTPResponse<JSONObject>(201, {}, {}) as never)
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          422,
          { message: "Not a collaborator" },
          {},
        ) as never,
      );

    await expect(
      creator.requestReviewers("tok", "acme", "checkout", 7, [
        "alice",
        "stale-user",
      ]),
    ).resolves.toBeUndefined();
    expect(postSpy).toHaveBeenCalledTimes(3);
  });
});
