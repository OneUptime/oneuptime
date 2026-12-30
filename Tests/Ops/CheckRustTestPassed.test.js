"use strict";

/**
 * Release gate for Rust Test (#21816): release.yml refuses to publish a
 * commit unless `.github/workflows/rust.yml` passed on that commit or on the
 * merged pull request whose head commit has the exact same git tree.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const {
  checkRustTestPassed,
} = require("../../Scripts/Release/CheckRustTestPassed");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

describe("CheckRustTestPassed", () => {
  const REPO = "OneUptime/oneuptime";
  const SHA = "1111111111111111111111111111111111111111";
  const PR_HEAD = "2222222222222222222222222222222222222222";
  const TREE_A = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
  const TREE_B = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

  test("passes when rust.yml completed with success directly on the release commit", async () => {
    const result = await checkRustTestPassed({
      repository: REPO,
      commitSha: SHA,
      retryDelaysMs: [0],
      sleep: async () => {},
      log: () => {},
      ghApi: (endpoint) => {
        if (endpoint.includes(`/runs?head_sha=${SHA}`)) {
          return {
            workflow_runs: [
              {
                id: 42,
                status: "completed",
                conclusion: "success",
                html_url:
                  "https://github.com/OneUptime/oneuptime/actions/runs/42",
              },
            ],
          };
        }
        throw new Error(`unexpected endpoint ${endpoint}`);
      },
    });

    expect(result.ok).toBe(true);
    expect(result.matchedSha).toBe(SHA);
    expect(result.viaPullRequest).toBeNull();
  });

  test("refuses when rust.yml only failed, cancelled, or is still running", async () => {
    const result = await checkRustTestPassed({
      repository: REPO,
      commitSha: SHA,
      retryDelaysMs: [0],
      sleep: async () => {},
      log: () => {},
      ghApi: (endpoint) => {
        if (endpoint.includes(`/runs?head_sha=${SHA}`)) {
          return {
            workflow_runs: [
              {
                id: 99,
                status: "completed",
                conclusion: "failure",
                html_url:
                  "https://github.com/OneUptime/oneuptime/actions/runs/99",
              },
              {
                id: 98,
                status: "completed",
                conclusion: "cancelled",
                html_url:
                  "https://github.com/OneUptime/oneuptime/actions/runs/98",
              },
            ],
          };
        }
        if (endpoint.endsWith(`/commits/${SHA}`)) {
          return { commit: { tree: { sha: TREE_A } } };
        }
        if (endpoint.endsWith(`/commits/${SHA}/pulls`)) {
          return [];
        }
        throw new Error(`unexpected endpoint ${endpoint}`);
      },
    });

    expect(result.ok).toBe(false);
    expect(result.reason).toContain("Refusing release");
    expect(result.reason).toContain("failure");
    expect(result.reason).toContain("actions/runs/99");
  });

  test("accepts a green rust.yml run on the squash-merged PR head when the git tree is identical", async () => {
    const result = await checkRustTestPassed({
      repository: REPO,
      commitSha: SHA,
      retryDelaysMs: [0],
      sleep: async () => {},
      log: () => {},
      ghApi: (endpoint) => {
        if (endpoint.includes(`/runs?head_sha=${SHA}`)) {
          return { workflow_runs: [] };
        }
        if (endpoint.endsWith(`/commits/${SHA}`)) {
          return { commit: { tree: { sha: TREE_A } } };
        }
        if (endpoint.endsWith(`/commits/${SHA}/pulls`)) {
          return [
            {
              number: 21900,
              merge_commit_sha: SHA,
              head: { sha: PR_HEAD },
            },
          ];
        }
        if (endpoint.endsWith(`/commits/${PR_HEAD}`)) {
          return { commit: { tree: { sha: TREE_A } } };
        }
        if (endpoint.includes(`/runs?head_sha=${PR_HEAD}`)) {
          return {
            workflow_runs: [
              {
                id: 777,
                status: "completed",
                conclusion: "success",
                html_url:
                  "https://github.com/OneUptime/oneuptime/actions/runs/777",
              },
            ],
          };
        }
        throw new Error(`unexpected endpoint ${endpoint}`);
      },
    });

    expect(result.ok).toBe(true);
    expect(result.matchedSha).toBe(PR_HEAD);
    expect(result.viaPullRequest).toBe(21900);
  });

  test("refuses a merged PR whose head tree differs from the release commit tree", async () => {
    const result = await checkRustTestPassed({
      repository: REPO,
      commitSha: SHA,
      retryDelaysMs: [0],
      sleep: async () => {},
      log: () => {},
      ghApi: (endpoint) => {
        if (endpoint.includes(`/runs?head_sha=${SHA}`)) {
          return { workflow_runs: [] };
        }
        if (endpoint.endsWith(`/commits/${SHA}`)) {
          return { commit: { tree: { sha: TREE_A } } };
        }
        if (endpoint.endsWith(`/commits/${SHA}/pulls`)) {
          return [
            {
              number: 21901,
              merge_commit_sha: SHA,
              head: { sha: PR_HEAD },
            },
          ];
        }
        if (endpoint.endsWith(`/commits/${PR_HEAD}`)) {
          return { commit: { tree: { sha: TREE_B } } };
        }
        throw new Error(`unexpected endpoint ${endpoint}`);
      },
    });

    expect(result.ok).toBe(false);
    expect(result.reason).toContain("differs from release commit tree");
  });

  /**
   * The gate's answer for a merged pull request with the release's tree, of whose
   * head GitHub names `answers` one after another, the last one from then on.
   */
  async function askedOfPullRequest(answers) {
    const waits = [];
    let asked = 0;
    const result = await checkRustTestPassed({
      repository: REPO,
      commitSha: SHA,
      retryDelaysMs: [5, 15],
      sleep: async (ms) => {
        waits.push(ms);
      },
      log: () => {},
      ghApi: (endpoint) => {
        if (endpoint.includes(`/runs?head_sha=${SHA}`)) {
          return { workflow_runs: [] };
        }
        if (endpoint.includes(`/runs?head_sha=${PR_HEAD}`)) {
          const runs = answers[Math.min(asked, answers.length - 1)];
          asked++;
          return { workflow_runs: runs };
        }
        if (endpoint.endsWith("/pulls")) {
          return [
            { number: 22313, merge_commit_sha: SHA, head: { sha: PR_HEAD } },
          ];
        }
        return { commit: { tree: { sha: TREE_A } } };
      },
    });
    return { result, waits, asked };
  }

  const GREEN = { id: 5, status: "completed", conclusion: "success" };
  const RED = { id: 6, status: "completed", conclusion: "failure" };

  test("asks again when GitHub names no run of the pull request (19.0.0)", async () => {
    const { result, waits, asked } = await askedOfPullRequest([
      [],
      [],
      [GREEN],
    ]);

    expect(result.ok).toBe(true);
    expect(result.run).toBe(GREEN);
    expect(asked).toBe(3);
    expect(waits).toEqual([5, 15]);
  });

  test("refuses when GitHub goes on naming no run, and asks once when it names one that failed", async () => {
    const none = await askedOfPullRequest([[]]);
    expect(none.result.ok).toBe(false);
    expect(none.result.reason).toContain("no Rust Test workflow runs found");
    expect(none.asked).toBe(3);

    const red = await askedOfPullRequest([[RED]]);
    expect(red.result.ok).toBe(false);
    expect(red.result.reason).toContain("latest run is failure");
    expect(red.asked).toBe(1);
    expect(red.waits).toEqual([]);
  });

  test("retries transient API failures and fails closed if retries are exhausted", async () => {
    let attempts = 0;
    const recovered = await checkRustTestPassed({
      repository: REPO,
      commitSha: SHA,
      retryDelaysMs: [0, 0],
      sleep: async () => {},
      log: () => {},
      ghApi: () => {
        attempts++;
        if (attempts < 3) {
          throw new Error("gh api exited with 1: HTTP 502 Bad Gateway");
        }
        return {
          workflow_runs: [
            {
              id: 1,
              status: "completed",
              conclusion: "success",
              html_url: "https://example.test/1",
            },
          ],
        };
      },
    });
    expect(recovered.ok).toBe(true);
    expect(attempts).toBe(3);

    await expect(
      checkRustTestPassed({
        repository: REPO,
        commitSha: SHA,
        retryDelaysMs: [0],
        sleep: async () => {},
        log: () => {},
        ghApi: () => {
          throw new Error("gh api exited with 1: HTTP 503 Service Unavailable");
        },
      }),
    ).rejects.toThrow(/HTTP 503/);
  });
});

describe("release.yml and rust.yml wiring (#21816)", () => {
  test("release.yml read-version gates release pushes on CheckRustTestPassed.js", () => {
    const release = yaml.load(read(".github/workflows/release.yml"));
    const readVersion = release.jobs["read-version"];

    expect(readVersion.permissions).toEqual(
      expect.objectContaining({
        contents: "read",
        actions: "read",
        "pull-requests": "read",
      }),
    );

    const checkout = readVersion.steps.find((step) => {
      return /^actions\/checkout@/.test(step.uses || "");
    });
    expect(checkout.with["sparse-checkout"]).toContain(
      "/Scripts/Release/CheckRustTestPassed.js",
    );

    const gate = readVersion.steps.find((step) => {
      return /CheckRustTestPassed\.js/.test(step.run || "");
    });
    expect(gate).toBeDefined();
    expect(gate.if).toBe("github.ref == 'refs/heads/release'");
  });

  test("rust.yml runs on path-filtered pushes to main, merge_group, and a multi-daily schedule without cancelling main", () => {
    const rust = yaml.load(read(".github/workflows/rust.yml"));

    expect(rust.concurrency["cancel-in-progress"]).toBe(
      "${{ github.event_name == 'pull_request' }}",
    );
    expect(rust.on.push.branches).toEqual(["main"]);
    expect(rust.on.push.paths).toEqual(rust.on.pull_request.paths);
    expect(Object.prototype.hasOwnProperty.call(rust.on, "merge_group")).toBe(
      true,
    );
    expect(rust.on.schedule.length).toBeGreaterThan(0);
    expect(
      Object.prototype.hasOwnProperty.call(rust.on, "workflow_dispatch"),
    ).toBe(true);
  });
});
