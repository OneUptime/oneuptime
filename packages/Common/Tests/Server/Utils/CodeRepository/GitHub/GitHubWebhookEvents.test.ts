import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "../../../../../Types/JSON";
import GitHubWebhookEvents, {
  DEFAULT_GITHUB_TRIGGER_LABEL,
  GitHubWebhookCheckFailure,
  GitHubWebhookDeploymentStatus,
  GitHubWebhookEvent,
  GitHubWebhookReleaseEvent,
  GitHubWebhookRepository,
  GitHubWebhookSender,
} from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubWebhookEvents";
import type { ParsedChangeEventEntry } from "../../../../../Server/Utils/Telemetry/ChangeEventRow";

/*
 * These readers are the boundary where a raw, attacker-influenced webhook
 * body becomes typed values the interactive GitHub app acts on - it opens
 * pull requests against whatever repository they name - so what matters is
 * as much what they REFUSE as what they extract. Every case below is a
 * payload shape GitHub can send or an attacker can forge, not a synthetic
 * type exercise.
 */

describe("GitHubWebhookEvents.getRepository", () => {
  test("splits owner/repo on the first slash", () => {
    const repository: GitHubWebhookRepository | null =
      GitHubWebhookEvents.getRepository({
        repository: { full_name: "OneUptime/oneuptime" },
      });

    expect(repository).toEqual({
      organizationName: "OneUptime",
      repositoryName: "oneuptime",
    });
  });

  /*
   * Neither half of a real full_name can contain a slash, so a name that
   * does is either a different shape than we think or an attempt to make
   * the repository read as one path and resolve as another. Splitting on
   * the first slash keeps everything after it in the repository name,
   * where it cannot become an extra path segment on its own.
   */
  test("keeps every later slash inside the repository name", () => {
    expect(
      GitHubWebhookEvents.getRepository({
        repository: { full_name: "owner/repo/../../other" },
      }),
    ).toEqual({
      organizationName: "owner",
      repositoryName: "repo/../../other",
    });
  });

  test.each([
    ["no repository key at all", {}],
    ["a repository that is not an object", { repository: "OneUptime/x" }],
    ["no full_name", { repository: { id: 1 } }],
    ["an empty full_name", { repository: { full_name: "" } }],
    ["no slash", { repository: { full_name: "oneuptime" } }],
    ["a leading slash, so no owner", { repository: { full_name: "/repo" } }],
    [
      "a trailing slash, so no repository",
      { repository: { full_name: "owner/" } },
    ],
    ["only a slash", { repository: { full_name: "/" } }],
  ])("returns null for %s", (_name: string, payload: JSONObject) => {
    expect(GitHubWebhookEvents.getRepository(payload)).toBeNull();
  });
});

describe("GitHubWebhookEvents.getInstallationId", () => {
  test("stringifies the numeric id GitHub actually sends", () => {
    expect(
      GitHubWebhookEvents.getInstallationId({ installation: { id: 12345678 } }),
    ).toBe("12345678");
  });

  /*
   * The installation id is what binds a webhook to a customer's stored
   * credentials, so "0" must not be read as "absent" and then fall through
   * to whatever the caller does without one.
   */
  test("keeps a zero id rather than reading it as missing", () => {
    expect(
      GitHubWebhookEvents.getInstallationId({ installation: { id: 0 } }),
    ).toBe("0");
  });

  test.each([
    ["no installation", {}],
    ["an installation without an id", { installation: { account: {} } }],
    ["an empty string id", { installation: { id: "" } }],
  ])("returns null for %s", (_name: string, payload: JSONObject) => {
    expect(GitHubWebhookEvents.getInstallationId(payload)).toBeNull();
  });
});

describe("GitHubWebhookEvents.getSender", () => {
  test("reads the login and the account type", () => {
    const sender: GitHubWebhookSender | null = GitHubWebhookEvents.getSender({
      sender: { login: "octocat", type: "User" },
    });

    expect(sender).toEqual({ login: "octocat", type: "User" });
  });

  /*
   * The app's own comments come back as webhooks, and the only thing
   * separating "a person asked for something" from "we are reacting to
   * ourselves" is this type being "Bot". It must survive a payload that
   * omits it as undefined rather than becoming some other string.
   */
  test("leaves the type undefined when GitHub omits it", () => {
    expect(
      GitHubWebhookEvents.getSender({ sender: { login: "octocat" } }),
    ).toEqual({ login: "octocat", type: undefined });
  });

  test("reports a Bot sender as a Bot", () => {
    expect(
      GitHubWebhookEvents.getSender({
        sender: { login: "oneuptime[bot]", type: "Bot" },
      })?.type,
    ).toBe("Bot");
  });

  test.each([
    ["no sender", {}],
    ["a sender with no login", { sender: { type: "User" } }],
    ["an empty login", { sender: { login: "", type: "User" } }],
  ])("returns null for %s", (_name: string, payload: JSONObject) => {
    expect(GitHubWebhookEvents.getSender(payload)).toBeNull();
  });
});

describe("GitHubWebhookEvents.getAction", () => {
  test("returns the action", () => {
    expect(GitHubWebhookEvents.getAction({ action: "opened" })).toBe("opened");
  });

  test.each([
    ["no action", {}],
    ["an empty action", { action: "" }],
  ])("returns null for %s", (_name: string, payload: JSONObject) => {
    expect(GitHubWebhookEvents.getAction(payload)).toBeNull();
  });
});

describe("GitHubWebhookEvents.isPullRequestIssue", () => {
  /*
   * issue_comment fires for both issues and pull requests and the payloads
   * are otherwise identical. Reading this wrong means trying to implement
   * an issue, or to revise a pull request that does not exist.
   */
  test("is true when the issue carries a pull_request link", () => {
    expect(
      GitHubWebhookEvents.isPullRequestIssue({
        number: 7,
        pull_request: { url: "https://api.github.com/repos/o/r/pulls/7" },
      }),
    ).toBe(true);
  });

  test.each([
    ["a plain issue", { number: 7 }],
    ["an explicitly null pull_request", { number: 7, pull_request: null }],
    ["undefined", undefined],
  ])("is false for %s", (_name: string, issue: JSONObject | undefined) => {
    expect(GitHubWebhookEvents.isPullRequestIssue(issue)).toBe(false);
  });
});

describe("GitHubWebhookEvents.getNumber", () => {
  test("returns the issue or pull request number", () => {
    expect(GitHubWebhookEvents.getNumber({ number: 3743 })).toBe(3743);
  });

  test("returns zero rather than null when the number is zero", () => {
    expect(GitHubWebhookEvents.getNumber({ number: 0 })).toBe(0);
  });

  /*
   * A number that arrives as a string is not coerced: everything
   * downstream builds API paths out of it, and "3743 OR 1=1" is a string
   * too. An unrecognised shape has to read as absent.
   */
  test.each([
    ["a stringified number", { number: "3743" }],
    ["no number", {}],
    ["undefined", undefined],
  ])(
    "returns null for %s",
    (_name: string, container: JSONObject | undefined) => {
      expect(GitHubWebhookEvents.getNumber(container)).toBeNull();
    },
  );
});

describe("GitHubWebhookEvents.getLabelNames", () => {
  test("returns every label name in order", () => {
    expect(
      GitHubWebhookEvents.getLabelNames({
        labels: [{ name: "bug" }, { name: "oneuptime" }],
      }),
    ).toEqual(["bug", "oneuptime"]);
  });

  test("drops entries with no usable name instead of emitting blanks", () => {
    expect(
      GitHubWebhookEvents.getLabelNames({
        labels: [{ name: "bug" }, { color: "ff0000" }, { name: "" }],
      }),
    ).toEqual(["bug"]);
  });

  test.each([
    ["an issue with no labels key", {}],
    ["an empty label array", { labels: [] }],
    ["undefined", undefined],
  ])(
    "returns an empty array for %s",
    (_name: string, issue: JSONObject | undefined) => {
      expect(GitHubWebhookEvents.getLabelNames(issue)).toEqual([]);
    },
  );
});

describe("GitHubWebhookEvents.hasLabel", () => {
  /*
   * GitHub labels are case-preserving but case-insensitively unique, so
   * "OneUptime" and "oneuptime" are the same label. An exact match would
   * silently ignore half the ways a customer can type the trigger.
   */
  test.each(["oneuptime", "OneUptime", "ONEUPTIME", "  OneUptime  "])(
    "matches %j against a differently-cased label",
    (labelName: string) => {
      expect(
        GitHubWebhookEvents.hasLabel({
          labelNames: ["Bug", "OnEuPtImE"],
          labelName: labelName,
        }),
      ).toBe(true);
    },
  );

  test("ignores surrounding whitespace on the label itself too", () => {
    expect(
      GitHubWebhookEvents.hasLabel({
        labelNames: [" oneuptime "],
        labelName: "oneuptime",
      }),
    ).toBe(true);
  });

  test("does not match a label that merely contains the wanted name", () => {
    expect(
      GitHubWebhookEvents.hasLabel({
        labelNames: ["oneuptime-triage"],
        labelName: "oneuptime",
      }),
    ).toBe(false);
  });

  /*
   * A blank configured label would otherwise match every empty-ish string
   * and hand the app every issue in the repository.
   */
  test.each(["", "   "])(
    "never matches when the wanted label is %j",
    (labelName: string) => {
      expect(
        GitHubWebhookEvents.hasLabel({
          labelNames: ["", "   ", "oneuptime"],
          labelName: labelName,
        }),
      ).toBe(false);
    },
  );

  test("is false when nothing is labelled", () => {
    expect(
      GitHubWebhookEvents.hasLabel({ labelNames: [], labelName: "oneuptime" }),
    ).toBe(false);
  });
});

describe("GitHubWebhookEvents contract", () => {
  /*
   * These strings are the values GitHub puts in the X-GitHub-Event header
   * and the default label customers are told to add. They are a wire
   * contract with GitHub and with existing repositories: renaming one
   * stops the app responding, with no error anywhere.
   */
  test("subscribes to the documented event names", () => {
    expect(
      Object.values(GitHubWebhookEvent).sort((a: string, b: string): number => {
        return a.localeCompare(b);
      }),
    ).toEqual([
      // Failing checks / workflows for CI auto-repair (#13179).
      "check_run",
      // A fix pull request's CI finishing (#12612).
      "check_suite",
      // Deployment status updates for first-class release lifecycle (#13213).
      "deployment_status",
      "installation",
      "installation_repositories",
      "issue_comment",
      "issues",
      "pull_request",
      "pull_request_review",
      "pull_request_review_comment",
      // Published / released GitHub Releases (#13213).
      "release",
      "workflow_run",
    ]);
  });

  test("keeps the default trigger label lowercase", () => {
    expect(DEFAULT_GITHUB_TRIGGER_LABEL).toBe("oneuptime");
  });

  test("the default trigger label matches itself however it is cased", () => {
    expect(
      GitHubWebhookEvents.hasLabel({
        labelNames: ["OneUptime"],
        labelName: DEFAULT_GITHUB_TRIGGER_LABEL,
      }),
    ).toBe(true);
  });
});

describe("GitHubWebhookEvents.isFailingCheckConclusion", () => {
  test.each(["failure", "FAILURE", "Failure"])(
    "returns true for %j",
    (conclusion: string) => {
      expect(GitHubWebhookEvents.isFailingCheckConclusion(conclusion)).toBe(
        true,
      );
    },
  );

  test.each([
    "success",
    "neutral",
    "skipped",
    "cancelled",
    "stale",
    "action_required",
    "timed_out",
    "",
    null,
    undefined,
  ])(
    "returns false for non-failure conclusion %j",
    (conclusion: string | null | undefined) => {
      expect(GitHubWebhookEvents.isFailingCheckConclusion(conclusion)).toBe(
        false,
      );
    },
  );
});

describe("GitHubWebhookEvents.getCheckRunFailure", () => {
  const HEAD_SHA: string = "0123456789abcdef0123456789abcdef01234567";

  function buildPayload(overrides?: Partial<JSONObject>): JSONObject {
    return {
      action: "completed",
      check_run: {
        id: 777,
        name: "Unit Tests",
        status: "completed",
        conclusion: "failure",
        head_sha: HEAD_SHA,
        html_url: "https://github.com/acme/api/runs/777",
        app: { slug: "github-actions" },
        output: {
          title: "2 tests failed",
          summary: "Failure in CheckoutService.test.ts",
          text: "Expected 200 but received 500",
        },
        pull_requests: [
          {
            number: 42,
            head: { sha: HEAD_SHA },
          },
        ],
        check_suite: {
          head_branch: "oneuptime/fix-42",
          pull_requests: [],
        },
      },
      ...overrides,
    };
  }

  test("parses a completed failing check_run with PR numbers, output and metadata", () => {
    const parsed: GitHubWebhookCheckFailure | null =
      GitHubWebhookEvents.getCheckRunFailure(buildPayload());

    expect(parsed).toEqual({
      event: GitHubWebhookEvent.CheckRun,
      name: "Unit Tests",
      conclusion: "failure",
      headSha: HEAD_SHA,
      headBranch: "oneuptime/fix-42",
      runId: 777,
      htmlUrl: "https://github.com/acme/api/runs/777",
      appSlug: "github-actions",
      outputTitle: "2 tests failed",
      outputSummary: "Failure in CheckoutService.test.ts",
      outputText: "Expected 200 but received 500",
      pullRequestNumbers: [42],
    });
  });

  test("falls back to check_suite.pull_requests when check_run.pull_requests is empty", () => {
    const payload: JSONObject = buildPayload();
    (payload["check_run"] as JSONObject)["pull_requests"] = [];
    ((payload["check_run"] as JSONObject)["check_suite"] as JSONObject)[
      "pull_requests"
    ] = [{ number: 99, head: { sha: HEAD_SHA } }];

    const parsed: GitHubWebhookCheckFailure | null =
      GitHubWebhookEvents.getCheckRunFailure(payload);

    expect(parsed?.pullRequestNumbers).toEqual([99]);
  });

  test("filters out PRs whose head SHA does not match the failing check SHA", () => {
    const payload: JSONObject = buildPayload();
    (payload["check_run"] as JSONObject)["pull_requests"] = [
      {
        number: 42,
        head: { sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" },
      },
      {
        number: 43,
        head: { sha: HEAD_SHA },
      },
    ];

    const parsed: GitHubWebhookCheckFailure | null =
      GitHubWebhookEvents.getCheckRunFailure(payload);

    expect(parsed?.pullRequestNumbers).toEqual([43]);
  });

  test.each([
    ["non-completed action", { action: "created" }],
    ["missing check_run", { check_run: undefined }],
    [
      "non-failure conclusion",
      {
        check_run: {
          id: 1,
          status: "completed",
          conclusion: "success",
          head_sha: HEAD_SHA,
        },
      },
    ],
    [
      "cancelled conclusion",
      {
        check_run: {
          id: 1,
          status: "completed",
          conclusion: "cancelled",
          head_sha: HEAD_SHA,
        },
      },
    ],
    [
      "in_progress status",
      {
        check_run: {
          id: 1,
          status: "in_progress",
          conclusion: "failure",
          head_sha: HEAD_SHA,
        },
      },
    ],
    [
      "invalid head_sha",
      {
        check_run: {
          id: 1,
          status: "completed",
          conclusion: "failure",
          head_sha: "not-a-sha",
        },
      },
    ],
  ])("returns null for %s", (_name: string, overrides: Partial<JSONObject>) => {
    expect(
      GitHubWebhookEvents.getCheckRunFailure(buildPayload(overrides)),
    ).toBeNull();
  });
});

describe("GitHubWebhookEvents.getWorkflowRunFailure", () => {
  const HEAD_SHA: string = "abcdef0123456789abcdef0123456789abcdef01";

  function buildPayload(overrides?: Partial<JSONObject>): JSONObject {
    return {
      action: "completed",
      workflow_run: {
        id: 8888,
        name: "CI Pipeline",
        status: "completed",
        conclusion: "failure",
        head_sha: HEAD_SHA,
        head_branch: "oneuptime/fix-checkout",
        html_url: "https://github.com/acme/api/actions/runs/8888",
        pull_requests: [
          {
            number: 55,
            head: { sha: HEAD_SHA },
          },
        ],
      },
      ...overrides,
    };
  }

  test("parses a completed failing workflow_run", () => {
    const parsed: GitHubWebhookCheckFailure | null =
      GitHubWebhookEvents.getWorkflowRunFailure(buildPayload());

    expect(parsed).toEqual({
      event: GitHubWebhookEvent.WorkflowRun,
      name: "CI Pipeline",
      conclusion: "failure",
      headSha: HEAD_SHA,
      headBranch: "oneuptime/fix-checkout",
      runId: 8888,
      htmlUrl: "https://github.com/acme/api/actions/runs/8888",
      pullRequestNumbers: [55],
    });
  });

  test("allows empty pull_requests while preserving headBranch for branch fallback lookup", () => {
    const payload: JSONObject = buildPayload();
    (payload["workflow_run"] as JSONObject)["pull_requests"] = [];

    const parsed: GitHubWebhookCheckFailure | null =
      GitHubWebhookEvents.getWorkflowRunFailure(payload);

    expect(parsed?.pullRequestNumbers).toEqual([]);
    expect(parsed?.headBranch).toBe("oneuptime/fix-checkout");
  });

  test("deduplicates and caps pull request numbers at 10", () => {
    const payload: JSONObject = buildPayload();
    (payload["workflow_run"] as JSONObject)["pull_requests"] = [
      1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
    ].map((num: number) => {
      return { number: num, head: { sha: HEAD_SHA } };
    });

    const parsed: GitHubWebhookCheckFailure | null =
      GitHubWebhookEvents.getWorkflowRunFailure(payload);

    expect(parsed?.pullRequestNumbers).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
  });

  test.each([
    ["requested action", { action: "requested" }],
    [
      "successful workflow_run",
      {
        workflow_run: {
          id: 8888,
          status: "completed",
          conclusion: "success",
          head_sha: HEAD_SHA,
        },
      },
    ],
    [
      "cancelled workflow_run",
      {
        workflow_run: {
          id: 8888,
          status: "completed",
          conclusion: "cancelled",
          head_sha: HEAD_SHA,
        },
      },
    ],
    ["missing workflow_run", { workflow_run: null }],
  ])("returns null for %s", (_name: string, overrides: Partial<JSONObject>) => {
    expect(
      GitHubWebhookEvents.getWorkflowRunFailure(buildPayload(overrides)),
    ).toBeNull();
  });
});

describe("GitHubWebhookEvents.getDeploymentStatus", () => {
  const SHA: string = "0123456789abcdef0123456789abcdef01234567";
  const PREV_SHA: string = "fedcba9876543210fedcba9876543210fedcba98";

  function buildPayload(overrides?: Partial<JSONObject>): JSONObject {
    return {
      action: "created",
      deployment_status: {
        id: 9001,
        state: "success",
        description: "Deployed release v2.4.0 (PR #108)",
        environment: "production",
        environment_url: "https://app.example.com",
        target_url: "https://github.com/acme/checkout/actions/runs/9001",
        created_at: "2026-10-19T10:20:00.000Z",
      },
      deployment: {
        id: 5001,
        sha: SHA,
        ref: "main",
        task: "deploy",
        environment: "production",
        description: "Deploy #109",
        payload: {
          version: "2.4.0",
          previous_sha: PREV_SHA,
          pull_requests: [108, { number: 110 }],
        },
      },
      repository: {
        full_name: "acme/checkout",
        html_url: "https://github.com/acme/checkout",
      },
      ...overrides,
    };
  }

  test("parses a successful deployment_status with SHA, environment, PR numbers, and URLs", () => {
    const parsed: GitHubWebhookDeploymentStatus | null =
      GitHubWebhookEvents.getDeploymentStatus(buildPayload());

    expect(parsed).toEqual({
      state: "success",
      commitSha: SHA,
      previousCommitSha: PREV_SHA,
      ref: "main",
      version: "2.4.0",
      environment: "production",
      task: "deploy",
      description: "Deployed release v2.4.0 (PR #108)",
      deploymentId: 5001,
      deploymentStatusId: 9001,
      targetUrl: "https://github.com/acme/checkout/actions/runs/9001",
      environmentUrl: "https://app.example.com",
      repositoryUrl: "https://github.com/acme/checkout",
      pullRequestNumbers: [108, 110, 109],
      isRollback: false,
      createdAt: new Date("2026-10-19T10:20:00.000Z"),
    });
  });

  test.each(["success", "failure", "error", "inactive"])(
    "accepts terminal state %j",
    (state: string) => {
      const payload: JSONObject = buildPayload();
      (payload["deployment_status"] as JSONObject)["state"] = state;

      expect(GitHubWebhookEvents.getDeploymentStatus(payload)?.state).toBe(
        state,
      );
    },
  );

  test("detects rollback from deployment payload or task", () => {
    const payload: JSONObject = buildPayload();
    ((payload["deployment"] as JSONObject)["payload"] as JSONObject)[
      "is_rollback"
    ] = true;

    const parsed: GitHubWebhookDeploymentStatus | null =
      GitHubWebhookEvents.getDeploymentStatus(payload);

    expect(parsed?.isRollback).toBe(true);

    const entry: ParsedChangeEventEntry =
      GitHubWebhookEvents.buildDeploymentStatusChangeEntry({
        repository: { organizationName: "acme", repositoryName: "checkout" },
        deploymentStatus: parsed!,
        deliveryId: "del-1",
        fallbackTime: new Date("2026-10-19T10:00:00.000Z"),
      });

    expect(entry.eventType).toBe("rollback");
    expect(entry.title).toBe("Rolled back checkout to 2.4.0 in production");
    expect(entry.attributes["oneuptime.change.is_rollback"]).toBe("true");
    expect(entry.attributes["vcs.change.id"]).toBe("108,110,109");
    expect(entry.attributes["vcs.ref.head.revision"]).toBe(SHA);
    expect(entry.attributes["oneuptime.change.previous_commit_sha"]).toBe(
      PREV_SHA,
    );
  });

  test.each([
    ["pending state", { deployment_status: { id: 1, state: "pending" } }],
    ["queued state", { deployment_status: { id: 1, state: "queued" } }],
    [
      "in_progress state",
      { deployment_status: { id: 1, state: "in_progress" } },
    ],
    ["wrong action", { action: "edited" }],
    ["missing deployment", { deployment: null }],
    [
      "invalid commit SHA",
      { deployment: { id: 1, sha: "not-hex!", ref: "main" } },
    ],
  ])("returns null for %s", (_name: string, overrides: Partial<JSONObject>) => {
    expect(
      GitHubWebhookEvents.getDeploymentStatus(buildPayload(overrides)),
    ).toBeNull();
  });
});

describe("GitHubWebhookEvents.getReleaseEvent", () => {
  function buildPayload(overrides?: Partial<JSONObject>): JSONObject {
    return {
      action: "published",
      release: {
        id: 77701,
        tag_name: "v3.1.0",
        name: "Release v3.1.0",
        target_commitish: "main",
        body: "Fixes timeout in https://github.com/acme/checkout/pull/201 and retry (#202)",
        draft: false,
        prerelease: false,
        html_url: "https://github.com/acme/checkout/releases/tag/v3.1.0",
        published_at: "2026-10-19T11:00:00.000Z",
      },
      repository: {
        full_name: "acme/checkout",
        html_url: "https://github.com/acme/checkout",
      },
      ...overrides,
    };
  }

  test("parses a published release with tag, branch, URL, and linked PRs", () => {
    const parsed: GitHubWebhookReleaseEvent | null =
      GitHubWebhookEvents.getReleaseEvent(buildPayload());

    expect(parsed).toEqual({
      action: "published",
      tagName: "v3.1.0",
      name: "Release v3.1.0",
      body: "Fixes timeout in https://github.com/acme/checkout/pull/201 and retry (#202)",
      prerelease: false,
      targetCommitish: "main",
      branch: "main",
      releaseId: 77701,
      htmlUrl: "https://github.com/acme/checkout/releases/tag/v3.1.0",
      repositoryUrl: "https://github.com/acme/checkout",
      pullRequestNumbers: [201, 202],
      publishedAt: new Date("2026-10-19T11:00:00.000Z"),
    });

    const entry: ParsedChangeEventEntry =
      GitHubWebhookEvents.buildReleaseChangeEntry({
        repository: { organizationName: "acme", repositoryName: "checkout" },
        release: parsed!,
        deliveryId: "del-rel-1",
        fallbackTime: new Date("2026-10-19T10:00:00.000Z"),
      });

    expect(entry.eventType).toBe("deployment");
    expect(entry.title).toBe("Released checkout v3.1.0");
    expect(entry.attributes).toMatchObject({
      "oneuptime.change.source": "github",
      "oneuptime.change.status": "succeeded",
      "service.version": "v3.1.0",
      "oneuptime.release.tag": "v3.1.0",
      "vcs.ref.head.name": "main",
      "vcs.change.id": "201,202",
      "oneuptime.release.url":
        "https://github.com/acme/checkout/releases/tag/v3.1.0",
      "oneuptime.github.release_id": "77701",
      "oneuptime.github.delivery_id": "del-rel-1",
    });
  });

  test("treats a 40-char target_commitish as commitSha instead of branch", () => {
    const sha: string = "1234567890abcdef1234567890abcdef12345678";
    const payload: JSONObject = buildPayload();
    (payload["release"] as JSONObject)["target_commitish"] = sha;
    payload["action"] = "released";

    const parsed: GitHubWebhookReleaseEvent | null =
      GitHubWebhookEvents.getReleaseEvent(payload);

    expect(parsed?.action).toBe("released");
    expect(parsed?.commitSha).toBe(sha);
    expect(parsed?.branch).toBeUndefined();
  });

  test.each([
    ["created action", { action: "created" }],
    ["edited action", { action: "edited" }],
    ["deleted action", { action: "deleted" }],
    [
      "draft release",
      {
        release: {
          id: 77701,
          tag_name: "v3.1.0",
          draft: true,
        },
      },
    ],
    [
      "missing tag_name",
      {
        release: {
          id: 77701,
          tag_name: "   ",
          draft: false,
        },
      },
    ],
    ["missing release object", { release: null }],
  ])("returns null for %s", (_name: string, overrides: Partial<JSONObject>) => {
    expect(
      GitHubWebhookEvents.getReleaseEvent(buildPayload(overrides)),
    ).toBeNull();
  });
});
