#!/usr/bin/env node
"use strict";

/**
 * Verifies that `.github/workflows/rust.yml` ("Rust Test") succeeded for the
 * release commit before `release.yml` builds and publishes a release (#21816).
 *
 * A release is cut by squash-merging a `release-<version>` pull request onto
 * `release` (RELEASING.md), so the release commit SHA itself may have no
 * direct `rust.yml` run even when its pull request passed `Rust Test` right
 * before merge. This check therefore accepts either:
 *
 *   1. a completed `rust.yml` run with `conclusion: "success"` whose
 *      `head_sha` equals `COMMIT_SHA`, or
 *   2. a merged pull request associated with `COMMIT_SHA` (`merge_commit_sha
 *      === COMMIT_SHA`) whose `head.sha` has the EXACT same git `tree.sha` as
 *      `COMMIT_SHA` and has a completed `rust.yml` run with `conclusion:
 *      "success"`.
 *
 * Transient GitHub API errors, and a pull request GitHub names no run for, are
 * retried with backoff; persistent errors always fail closed (exit 1) so an API
 * outage can never bypass the gate.
 */

const { spawnSync } = require("child_process");

const WORKFLOW_FILE = "rust.yml";
const DEFAULT_RETRY_DELAYS_MS = [5000, 15000, 30000];

function defaultSleep(ms) {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

function defaultGhApi(endpoint) {
  const result = spawnSync("gh", ["api", endpoint], {
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
  });

  if (result.error) {
    throw new Error(`gh api ${endpoint} failed: ${result.error.message}`);
  }

  if (result.status !== 0) {
    const detail = (result.stderr || result.stdout || "").trim();
    const error = new Error(
      `gh api ${endpoint} exited with ${result.status}: ${detail}`,
    );
    error.detail = detail;
    throw error;
  }

  try {
    return JSON.parse(result.stdout);
  } catch (error) {
    throw new Error(
      `gh api ${endpoint} returned invalid JSON: ${error.message}`,
    );
  }
}

function isNonRetryableApiError(error) {
  const text = `${error && error.message ? error.message : ""} ${error && error.detail ? error.detail : ""}`;
  return /\bHTTP (?:400|401|403|404|422)\b/.test(text);
}

async function callWithRetry(fn, endpoint, retryDelaysMs, sleep, log) {
  const maxAttempts = retryDelaysMs.length + 1;

  for (let attempt = 1; ; attempt++) {
    try {
      return await fn(endpoint);
    } catch (error) {
      if (attempt >= maxAttempts || isNonRetryableApiError(error)) {
        throw error;
      }

      const delayMs = retryDelaysMs[attempt - 1];
      log(
        `GitHub API call ${endpoint} failed on attempt ${attempt}/${maxAttempts}; retrying in ${Math.round(delayMs / 1000)}s: ${error.message}`,
      );
      await sleep(delayMs);
    }
  }
}

function findSuccessfulRun(runs) {
  if (!Array.isArray(runs)) {
    return null;
  }

  return (
    runs.find((run) => {
      return run && run.status === "completed" && run.conclusion === "success";
    }) || null
  );
}

function summarizeLatestRun(runs) {
  if (!Array.isArray(runs) || runs.length === 0) {
    return "no Rust Test workflow runs found";
  }

  const latest = runs[0];
  const state =
    latest.status === "completed"
      ? latest.conclusion || "completed"
      : latest.status || "unknown";
  const url = latest.html_url ? ` (${latest.html_url})` : "";
  return `latest run is ${state}${url}`;
}

async function fetchRunsForSha(repository, sha, api) {
  const endpoint = `repos/${repository}/actions/workflows/${WORKFLOW_FILE}/runs?head_sha=${encodeURIComponent(sha)}&per_page=100`;
  const data = await api(endpoint);
  return Array.isArray(data && data.workflow_runs) ? data.workflow_runs : [];
}

/**
 * The runs of a release's pull request. Opening it starts one, so none at all
 * is what GitHub answers for a moment, as it did to 19.0.0 a minute after its
 * run had ended: it is asked again.
 */
async function fetchRunsForPullRequest(repository, sha, api, options) {
  for (let attempt = 0; ; attempt++) {
    const runs = await fetchRunsForSha(repository, sha, api);
    if (runs.length > 0 || attempt >= options.retryDelaysMs.length) {
      return runs;
    }

    const delayMs = options.retryDelaysMs[attempt];
    options.log(
      `GitHub names no Rust Test run for ${sha}; asking again in ${Math.round(delayMs / 1000)}s`,
    );
    await options.sleep(delayMs);
  }
}

async function fetchCommitTreeSha(repository, sha, api) {
  const endpoint = `repos/${repository}/commits/${encodeURIComponent(sha)}`;
  const data = await api(endpoint);
  const treeSha =
    data && data.commit && data.commit.tree && data.commit.tree.sha;

  if (!treeSha || typeof treeSha !== "string") {
    throw new Error(`Could not read git tree SHA for commit ${sha}`);
  }

  return treeSha;
}

async function fetchAssociatedPulls(repository, sha, api) {
  const endpoint = `repos/${repository}/commits/${encodeURIComponent(sha)}/pulls`;
  const data = await api(endpoint);
  return Array.isArray(data) ? data : [];
}

async function checkRustTestPassed(options) {
  const repository = options.repository;
  const commitSha = options.commitSha;
  const ghApi = options.ghApi || defaultGhApi;
  const retryDelaysMs = options.retryDelaysMs || DEFAULT_RETRY_DELAYS_MS;
  const sleep = options.sleep || defaultSleep;
  const log = options.log || console.error;

  if (!repository || !commitSha) {
    return {
      ok: false,
      reason: "REPOSITORY and COMMIT_SHA are required to verify Rust Test.",
    };
  }

  const api = (endpoint) => {
    return callWithRetry(ghApi, endpoint, retryDelaysMs, sleep, log);
  };

  const directRuns = await fetchRunsForSha(repository, commitSha, api);
  const directSuccess = findSuccessfulRun(directRuns);

  if (directSuccess) {
    return {
      ok: true,
      matchedSha: commitSha,
      viaPullRequest: null,
      run: directSuccess,
    };
  }

  const commitTreeSha = await fetchCommitTreeSha(repository, commitSha, api);
  const pulls = await fetchAssociatedPulls(repository, commitSha, api);
  const diagnostics = [
    `commit ${commitSha}: ${summarizeLatestRun(directRuns)}`,
  ];

  for (const pr of pulls) {
    if (!pr || pr.merge_commit_sha !== commitSha) {
      continue;
    }

    const headSha = pr.head && pr.head.sha;
    if (!headSha || headSha === commitSha) {
      continue;
    }

    const prTreeSha = await fetchCommitTreeSha(repository, headSha, api);
    if (prTreeSha !== commitTreeSha) {
      diagnostics.push(
        `PR #${pr.number} head ${headSha}: tree ${prTreeSha} differs from release commit tree ${commitTreeSha}`,
      );
      continue;
    }

    const prRuns = await fetchRunsForPullRequest(repository, headSha, api, {
      retryDelaysMs,
      sleep,
      log,
    });
    const prSuccess = findSuccessfulRun(prRuns);
    if (prSuccess) {
      return {
        ok: true,
        matchedSha: headSha,
        viaPullRequest: pr.number,
        run: prSuccess,
      };
    }

    diagnostics.push(
      `PR #${pr.number} head ${headSha} (same tree): ${summarizeLatestRun(prRuns)}`,
    );
  }

  return {
    ok: false,
    reason: `Refusing release: Rust Test (${WORKFLOW_FILE}) has not passed for ${commitSha}. Checked: ${diagnostics.join("; ")}.`,
  };
}

async function main() {
  const repository =
    process.env["REPOSITORY"] || process.env["GITHUB_REPOSITORY"] || "";
  const commitSha =
    process.env["COMMIT_SHA"] || process.env["GITHUB_SHA"] || "";

  let result;
  try {
    result = await checkRustTestPassed({ repository, commitSha });
  } catch (error) {
    console.error(
      `::error::Could not verify whether Rust Test passed for ${commitSha}: ${error.message}`,
    );
    process.exit(1);
  }

  if (!result.ok) {
    console.error(`::error::${result.reason}`);
    process.exit(1);
  }

  const via = result.viaPullRequest
    ? ` (via merged PR #${result.viaPullRequest} head ${result.matchedSha}, identical tree)`
    : "";
  const runUrl =
    result.run && result.run.html_url ? ` ${result.run.html_url}` : "";
  console.log(
    `Verified Rust Test (${WORKFLOW_FILE}) passed for ${commitSha}${via}.${runUrl}`,
  );
}

if (require.main === module) {
  main();
}

module.exports = {
  WORKFLOW_FILE,
  checkRustTestPassed,
  findSuccessfulRun,
  isNonRetryableApiError,
};
