/*
 * The GitHub webhook events the interactive app subscribes to, and the small
 * amount of shape-reading needed to get from a raw payload to "who said what,
 * where".
 *
 * Split out from the handler because these are the only places a raw,
 * attacker-influenced JSON blob is turned into typed values, and they should
 * be readable — and testable — without the surrounding orchestration.
 */

import { JSONArray, JSONObject } from "../../../../Types/JSON";

// The label that hands an issue to the app when no other is configured.
export const DEFAULT_GITHUB_TRIGGER_LABEL: string = "oneuptime";

export enum GitHubWebhookEvent {
  IssueComment = "issue_comment",
  Issues = "issues",
  PullRequest = "pull_request",
  PullRequestReview = "pull_request_review",
  PullRequestReviewComment = "pull_request_review_comment",
  Installation = "installation",
  InstallationRepositories = "installation_repositories",
  CheckSuite = "check_suite",
  CheckRun = "check_run",
  WorkflowRun = "workflow_run",
}

export interface GitHubWebhookCheckFailure {
  event: GitHubWebhookEvent.CheckRun | GitHubWebhookEvent.WorkflowRun;
  name: string;
  conclusion: string;
  headSha: string;
  headBranch?: string | undefined;
  // Check run ID (for check_run) or workflow run ID (for workflow_run).
  runId?: number | undefined;
  htmlUrl?: string | undefined;
  // App slug for check_run (e.g. "oneuptime") to avoid self-triggering loops.
  appSlug?: string | undefined;
  outputTitle?: string | undefined;
  outputSummary?: string | undefined;
  outputText?: string | undefined;
  pullRequestNumbers: Array<number>;
}

const COMMIT_SHA_PATTERN: RegExp = /^[0-9a-f]{40}$/i;
const MAX_PULL_REQUESTS_ON_CHECK: number = 10;

export interface GitHubWebhookRepository {
  organizationName: string;
  repositoryName: string;
}

export interface GitHubWebhookSender {
  login: string;
  // "User" or "Bot". GitHub App comments are always "Bot".
  type: string | undefined;
}

export default class GitHubWebhookEvents {
  /*
   * `full_name` is "owner/repo". Splitting on the FIRST slash is deliberate:
   * an owner name cannot contain one, a repository name cannot either, and
   * anything that does not split cleanly into two non-empty parts is not a
   * shape we should act on.
   */
  public static getRepository(
    payload: JSONObject,
  ): GitHubWebhookRepository | null {
    const fullName: string | undefined = (
      payload["repository"] as JSONObject
    )?.["full_name"]?.toString();

    if (!fullName) {
      return null;
    }

    const separatorIndex: number = fullName.indexOf("/");

    if (separatorIndex <= 0 || separatorIndex === fullName.length - 1) {
      return null;
    }

    return {
      organizationName: fullName.substring(0, separatorIndex),
      repositoryName: fullName.substring(separatorIndex + 1),
    };
  }

  public static getInstallationId(payload: JSONObject): string | null {
    const installationId: string | undefined = (
      payload["installation"] as JSONObject
    )?.["id"]?.toString();

    return installationId || null;
  }

  public static getSender(payload: JSONObject): GitHubWebhookSender | null {
    const sender: JSONObject | undefined = payload["sender"] as JSONObject;
    const login: string | undefined = sender?.["login"]?.toString();

    if (!login) {
      return null;
    }

    return {
      login: login,
      type: sender?.["type"]?.toString(),
    };
  }

  public static getAction(payload: JSONObject): string | null {
    return payload["action"]?.toString() || null;
  }

  /*
   * On `issue_comment`, GitHub sends the SAME event for issues and for pull
   * requests — a pull request is an issue with a `pull_request` key. This is
   * the only reliable way to tell them apart, and getting it wrong means
   * trying to revise an issue or implement a pull request.
   */
  public static isPullRequestIssue(issue: JSONObject | undefined): boolean {
    return Boolean(issue?.["pull_request"]);
  }

  public static getNumber(container: JSONObject | undefined): number | null {
    const value: unknown = container?.["number"];

    return typeof value === "number" ? value : null;
  }

  public static getLabelNames(issue: JSONObject | undefined): Array<string> {
    const labels: JSONArray = (issue?.["labels"] as JSONArray) || [];

    return labels
      .map((label: JSONObject) => {
        return ((label as JSONObject)?.["name"] as string) || "";
      })
      .filter((name: string) => {
        return Boolean(name);
      });
  }

  /*
   * Case-insensitive because GitHub labels are case-preserving but
   * case-insensitively unique, so "OneUptime" and "oneuptime" are the same
   * label and a configuration that matched exactly would miss half of them.
   */
  public static hasLabel(data: {
    labelNames: Array<string>;
    labelName: string;
  }): boolean {
    const wanted: string = data.labelName.trim().toLowerCase();

    if (!wanted) {
      return false;
    }

    return data.labelNames.some((name: string) => {
      return name.trim().toLowerCase() === wanted;
    });
  }

  /*
   * Only a genuine "failure" conclusion triggers CI auto-repair: cancelled
   * runs happen whenever a newer commit supersedes an older workflow, and
   * neutral/skipped/action_required are not code failures to fix.
   */
  public static isFailingCheckConclusion(
    conclusion: string | null | undefined,
  ): boolean {
    return (
      typeof conclusion === "string" && conclusion.toLowerCase() === "failure"
    );
  }

  /*
   * Parses a completed, failing GitHub `check_run` webhook payload. Returns
   * null for every other action, status, conclusion, or malformed shape.
   */
  public static getCheckRunFailure(
    payload: JSONObject,
  ): GitHubWebhookCheckFailure | null {
    if (GitHubWebhookEvents.getAction(payload) !== "completed") {
      return null;
    }

    const checkRun: JSONObject | undefined = payload["check_run"] as
      | JSONObject
      | undefined;

    if (!checkRun || typeof checkRun !== "object" || Array.isArray(checkRun)) {
      return null;
    }

    const status: string | undefined = checkRun["status"]?.toString();

    if (status && status.toLowerCase() !== "completed") {
      return null;
    }

    const conclusion: string | undefined = checkRun["conclusion"]?.toString();

    if (!GitHubWebhookEvents.isFailingCheckConclusion(conclusion)) {
      return null;
    }

    const headSha: unknown = checkRun["head_sha"];

    if (typeof headSha !== "string" || !COMMIT_SHA_PATTERN.test(headSha)) {
      return null;
    }

    const checkSuite: JSONObject | undefined = checkRun["check_suite"] as
      | JSONObject
      | undefined;

    const directPrNumbers: Array<number> =
      GitHubWebhookEvents.readPullRequestNumbers({
        listed: checkRun["pull_requests"],
        headSha,
      });

    const pullRequestNumbers: Array<number> =
      directPrNumbers.length > 0
        ? directPrNumbers
        : GitHubWebhookEvents.readPullRequestNumbers({
            listed: checkSuite?.["pull_requests"],
            headSha,
          });

    const headBranch: string | undefined =
      typeof checkSuite?.["head_branch"] === "string" &&
      checkSuite["head_branch"].trim()
        ? checkSuite["head_branch"].trim()
        : undefined;

    const rawId: unknown = checkRun["id"];
    const runId: number | undefined =
      typeof rawId === "number" && Number.isSafeInteger(rawId) && rawId > 0
        ? rawId
        : undefined;

    const app: JSONObject | undefined = checkRun["app"] as
      | JSONObject
      | undefined;
    const appSlug: string | undefined =
      typeof app?.["slug"] === "string" && app["slug"].trim()
        ? app["slug"].trim()
        : undefined;

    const output: JSONObject | undefined = checkRun["output"] as
      | JSONObject
      | undefined;

    const outputTitle: string | undefined =
      typeof output?.["title"] === "string" && output["title"].trim()
        ? output["title"].trim()
        : undefined;
    const outputSummary: string | undefined =
      typeof output?.["summary"] === "string" && output["summary"].trim()
        ? output["summary"].trim()
        : undefined;
    const outputText: string | undefined =
      typeof output?.["text"] === "string" && output["text"].trim()
        ? output["text"].trim()
        : undefined;

    const htmlUrl: string | undefined =
      typeof checkRun["html_url"] === "string" && checkRun["html_url"].trim()
        ? checkRun["html_url"].trim()
        : typeof checkRun["details_url"] === "string" &&
            checkRun["details_url"].trim()
          ? checkRun["details_url"].trim()
          : undefined;

    const name: string =
      (typeof checkRun["name"] === "string" && checkRun["name"].trim()) ||
      "CI check";

    return {
      event: GitHubWebhookEvent.CheckRun,
      name,
      conclusion: conclusion!.toLowerCase(),
      headSha,
      ...(headBranch ? { headBranch } : {}),
      ...(runId !== undefined ? { runId } : {}),
      ...(htmlUrl ? { htmlUrl } : {}),
      ...(appSlug ? { appSlug } : {}),
      ...(outputTitle ? { outputTitle } : {}),
      ...(outputSummary ? { outputSummary } : {}),
      ...(outputText ? { outputText } : {}),
      pullRequestNumbers,
    };
  }

  /*
   * Parses a completed, failing GitHub `workflow_run` webhook payload. Returns
   * null for every other action, status, conclusion, or malformed shape.
   */
  public static getWorkflowRunFailure(
    payload: JSONObject,
  ): GitHubWebhookCheckFailure | null {
    if (GitHubWebhookEvents.getAction(payload) !== "completed") {
      return null;
    }

    const workflowRun: JSONObject | undefined = payload["workflow_run"] as
      | JSONObject
      | undefined;

    if (
      !workflowRun ||
      typeof workflowRun !== "object" ||
      Array.isArray(workflowRun)
    ) {
      return null;
    }

    const status: string | undefined = workflowRun["status"]?.toString();

    if (status && status.toLowerCase() !== "completed") {
      return null;
    }

    const conclusion: string | undefined =
      workflowRun["conclusion"]?.toString();

    if (!GitHubWebhookEvents.isFailingCheckConclusion(conclusion)) {
      return null;
    }

    const headSha: unknown = workflowRun["head_sha"];

    if (typeof headSha !== "string" || !COMMIT_SHA_PATTERN.test(headSha)) {
      return null;
    }

    const pullRequestNumbers: Array<number> =
      GitHubWebhookEvents.readPullRequestNumbers({
        listed: workflowRun["pull_requests"],
        headSha,
      });

    const headBranch: string | undefined =
      typeof workflowRun["head_branch"] === "string" &&
      workflowRun["head_branch"].trim()
        ? workflowRun["head_branch"].trim()
        : undefined;

    const rawId: unknown = workflowRun["id"];
    const runId: number | undefined =
      typeof rawId === "number" && Number.isSafeInteger(rawId) && rawId > 0
        ? rawId
        : undefined;

    const htmlUrl: string | undefined =
      typeof workflowRun["html_url"] === "string" &&
      workflowRun["html_url"].trim()
        ? workflowRun["html_url"].trim()
        : undefined;

    const name: string =
      (typeof workflowRun["name"] === "string" && workflowRun["name"].trim()) ||
      (typeof workflowRun["display_title"] === "string" &&
        workflowRun["display_title"].trim()) ||
      "GitHub Actions workflow";

    return {
      event: GitHubWebhookEvent.WorkflowRun,
      name,
      conclusion: conclusion!.toLowerCase(),
      headSha,
      ...(headBranch ? { headBranch } : {}),
      ...(runId !== undefined ? { runId } : {}),
      ...(htmlUrl ? { htmlUrl } : {}),
      pullRequestNumbers,
    };
  }

  private static readPullRequestNumbers(data: {
    listed: unknown;
    headSha: string;
  }): Array<number> {
    if (!Array.isArray(data.listed)) {
      return [];
    }

    const numbers: Set<number> = new Set();

    for (const entry of data.listed as Array<JSONObject | null>) {
      const pullRequestNumber: number | null = GitHubWebhookEvents.getNumber(
        entry || undefined,
      );

      if (
        pullRequestNumber === null ||
        !Number.isSafeInteger(pullRequestNumber) ||
        pullRequestNumber <= 0
      ) {
        continue;
      }

      const listedHeadSha: unknown = (
        entry?.["head"] as JSONObject | undefined
      )?.["sha"];

      if (
        typeof listedHeadSha === "string" &&
        listedHeadSha.toLowerCase() !== data.headSha.toLowerCase()
      ) {
        continue;
      }

      numbers.add(pullRequestNumber);

      if (numbers.size >= MAX_PULL_REQUESTS_ON_CHECK) {
        break;
      }
    }

    return Array.from(numbers);
  }
}
