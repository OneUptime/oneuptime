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
import Dictionary from "../../../../Types/Dictionary";
import {
  ChangeEventAttribute,
  ChangeEventSource,
  ChangeEventStatus,
  ChangeEventType,
  shortCommitSha,
} from "../../../../Utils/Telemetry/ChangeEventFields";
import type { ParsedChangeEventEntry } from "../../Telemetry/ChangeEventRow";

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
  DeploymentStatus = "deployment_status",
  Release = "release",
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
const FLEXIBLE_COMMIT_SHA_PATTERN: RegExp = /^[0-9a-f]{7,64}$/i;
const ROLLBACK_TEXT_PATTERN: RegExp = /\brollback\b/i;
const DIGITS_ONLY_PATTERN: RegExp = /^\d+$/;
const LINKED_PR_PATTERN: RegExp = /\/pull\/(\d+)\b|(?:^|[\s([,])#(\d+)\b/gi;
const MAX_PULL_REQUESTS_ON_CHECK: number = 10;
const MAX_PULL_REQUESTS_ON_RELEASE: number = 20;
const MAX_RELEASE_FIELD_LENGTH: number = 200;
const MAX_RELEASE_BODY_LENGTH: number = 2000;

export type GitHubDeploymentStatusState =
  | "success"
  | "failure"
  | "error"
  | "inactive";

export interface GitHubWebhookDeploymentStatus {
  state: GitHubDeploymentStatusState;
  commitSha: string;
  previousCommitSha?: string | undefined;
  ref?: string | undefined;
  version?: string | undefined;
  environment?: string | undefined;
  task?: string | undefined;
  description?: string | undefined;
  deploymentId?: number | undefined;
  deploymentStatusId?: number | undefined;
  targetUrl?: string | undefined;
  environmentUrl?: string | undefined;
  repositoryUrl?: string | undefined;
  pullRequestNumbers: Array<number>;
  isRollback: boolean;
  createdAt?: Date | undefined;
}

export interface GitHubWebhookReleaseEvent {
  action: "published" | "released";
  tagName: string;
  name: string;
  body?: string | undefined;
  prerelease: boolean;
  targetCommitish?: string | undefined;
  commitSha?: string | undefined;
  branch?: string | undefined;
  releaseId?: number | undefined;
  htmlUrl?: string | undefined;
  repositoryUrl?: string | undefined;
  pullRequestNumbers: Array<number>;
  publishedAt?: Date | undefined;
}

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

  /*
   * Parses an actionable GitHub `deployment_status` webhook payload.
   * Terminal/meaningful states ("success", "failure", "error", "inactive")
   * produce a structured deployment status; transient states ("pending",
   * "queued", "in_progress") and malformed payloads return null.
   */
  public static getDeploymentStatus(
    payload: JSONObject,
  ): GitHubWebhookDeploymentStatus | null {
    if (GitHubWebhookEvents.getAction(payload) !== "created") {
      return null;
    }

    const deploymentStatus: JSONObject | undefined = payload[
      "deployment_status"
    ] as JSONObject | undefined;
    const deployment: JSONObject | undefined = payload["deployment"] as
      | JSONObject
      | undefined;

    if (
      !deploymentStatus ||
      typeof deploymentStatus !== "object" ||
      Array.isArray(deploymentStatus) ||
      !deployment ||
      typeof deployment !== "object" ||
      Array.isArray(deployment)
    ) {
      return null;
    }

    const rawState: string | undefined = deploymentStatus["state"]
      ?.toString()
      .trim()
      .toLowerCase();

    if (
      rawState !== "success" &&
      rawState !== "failure" &&
      rawState !== "error" &&
      rawState !== "inactive"
    ) {
      return null;
    }

    const rawSha: unknown = deployment["sha"];

    if (
      typeof rawSha !== "string" ||
      !FLEXIBLE_COMMIT_SHA_PATTERN.test(rawSha.trim())
    ) {
      return null;
    }

    const commitSha: string = rawSha.trim();
    const rawDeploymentPayload: unknown = deployment["payload"];
    const deploymentPayload: JSONObject | undefined =
      rawDeploymentPayload &&
      typeof rawDeploymentPayload === "object" &&
      !Array.isArray(rawDeploymentPayload)
        ? (rawDeploymentPayload as JSONObject)
        : undefined;

    const ref: string | undefined = GitHubWebhookEvents.readTrimmedString(
      deployment["ref"],
      MAX_RELEASE_FIELD_LENGTH,
    );
    const environment: string | undefined =
      GitHubWebhookEvents.readTrimmedString(
        deploymentStatus["environment"] ??
          deployment["environment"] ??
          deployment["original_environment"],
        MAX_RELEASE_FIELD_LENGTH,
      );
    const task: string | undefined = GitHubWebhookEvents.readTrimmedString(
      deployment["task"],
      MAX_RELEASE_FIELD_LENGTH,
    );
    const description: string | undefined =
      GitHubWebhookEvents.readTrimmedString(
        deploymentStatus["description"] ?? deployment["description"],
        MAX_RELEASE_BODY_LENGTH,
      );
    const version: string | undefined = GitHubWebhookEvents.readTrimmedString(
      deploymentPayload?.["version"] ??
        deploymentPayload?.["release"] ??
        deploymentPayload?.["tag"],
      MAX_RELEASE_FIELD_LENGTH,
    );

    const rawPreviousSha: string | undefined =
      GitHubWebhookEvents.readTrimmedString(
        deploymentPayload?.["previous_sha"] ??
          deploymentPayload?.["previousCommitSha"] ??
          deploymentPayload?.["previous_commit_sha"],
        MAX_RELEASE_FIELD_LENGTH,
      );
    const previousCommitSha: string | undefined =
      rawPreviousSha && FLEXIBLE_COMMIT_SHA_PATTERN.test(rawPreviousSha)
        ? rawPreviousSha
        : undefined;

    const deploymentId: number | undefined =
      GitHubWebhookEvents.readPositiveInteger(deployment["id"]);
    const deploymentStatusId: number | undefined =
      GitHubWebhookEvents.readPositiveInteger(deploymentStatus["id"]);

    const targetUrl: string | undefined = GitHubWebhookEvents.readTrimmedString(
      deploymentStatus["target_url"] ?? deploymentStatus["log_url"],
      MAX_RELEASE_BODY_LENGTH,
    );
    const environmentUrl: string | undefined =
      GitHubWebhookEvents.readTrimmedString(
        deploymentStatus["environment_url"],
        MAX_RELEASE_BODY_LENGTH,
      );
    const repositoryObj: JSONObject | undefined = payload["repository"] as
      | JSONObject
      | undefined;
    const repositoryUrl: string | undefined =
      GitHubWebhookEvents.readTrimmedString(
        repositoryObj?.["html_url"],
        MAX_RELEASE_BODY_LENGTH,
      );

    const pullRequestNumbers: Array<number> =
      GitHubWebhookEvents.extractLinkedPullRequestNumbers({
        payloadContainer: deploymentPayload,
        texts: [
          GitHubWebhookEvents.readTrimmedString(
            deploymentStatus["description"],
            MAX_RELEASE_BODY_LENGTH,
          ),
          GitHubWebhookEvents.readTrimmedString(
            deployment["description"],
            MAX_RELEASE_BODY_LENGTH,
          ),
        ],
      });

    const isRollback: boolean =
      deploymentPayload?.["is_rollback"] === true ||
      deploymentPayload?.["rollback"] === true ||
      (Boolean(task) && ROLLBACK_TEXT_PATTERN.test(task!)) ||
      (Boolean(description) && ROLLBACK_TEXT_PATTERN.test(description!));

    const createdAt: Date | undefined = GitHubWebhookEvents.readIsoDate(
      deploymentStatus["created_at"] ??
        deploymentStatus["updated_at"] ??
        deployment["created_at"],
    );

    return {
      state: rawState,
      commitSha,
      ...(previousCommitSha ? { previousCommitSha } : {}),
      ...(ref ? { ref } : {}),
      ...(version ? { version } : {}),
      ...(environment ? { environment } : {}),
      ...(task ? { task } : {}),
      ...(description ? { description } : {}),
      ...(deploymentId !== undefined ? { deploymentId } : {}),
      ...(deploymentStatusId !== undefined ? { deploymentStatusId } : {}),
      ...(targetUrl ? { targetUrl } : {}),
      ...(environmentUrl ? { environmentUrl } : {}),
      ...(repositoryUrl ? { repositoryUrl } : {}),
      pullRequestNumbers,
      isRollback,
      ...(createdAt ? { createdAt } : {}),
    };
  }

  /*
   * Parses a GitHub `release` webhook payload for published/released releases.
   * Drafts, edits, deletions, and malformed payloads return null.
   */
  public static getReleaseEvent(
    payload: JSONObject,
  ): GitHubWebhookReleaseEvent | null {
    const action: string | null = GitHubWebhookEvents.getAction(payload);

    if (action !== "published" && action !== "released") {
      return null;
    }

    const release: JSONObject | undefined = payload["release"] as
      | JSONObject
      | undefined;

    if (!release || typeof release !== "object" || Array.isArray(release)) {
      return null;
    }

    if (release["draft"] === true) {
      return null;
    }

    const tagName: string | undefined = GitHubWebhookEvents.readTrimmedString(
      release["tag_name"],
      MAX_RELEASE_FIELD_LENGTH,
    );

    if (!tagName) {
      return null;
    }

    const name: string =
      GitHubWebhookEvents.readTrimmedString(
        release["name"],
        MAX_RELEASE_FIELD_LENGTH,
      ) || tagName;
    const body: string | undefined = GitHubWebhookEvents.readTrimmedString(
      release["body"],
      MAX_RELEASE_BODY_LENGTH,
    );
    const prerelease: boolean = release["prerelease"] === true;
    const targetCommitish: string | undefined =
      GitHubWebhookEvents.readTrimmedString(
        release["target_commitish"],
        MAX_RELEASE_FIELD_LENGTH,
      );

    const isCommitishSha: boolean =
      Boolean(targetCommitish) &&
      FLEXIBLE_COMMIT_SHA_PATTERN.test(targetCommitish!);
    const commitSha: string | undefined = isCommitishSha
      ? targetCommitish
      : undefined;
    const branch: string | undefined =
      targetCommitish && !isCommitishSha ? targetCommitish : undefined;

    const releaseId: number | undefined =
      GitHubWebhookEvents.readPositiveInteger(release["id"]);
    const htmlUrl: string | undefined = GitHubWebhookEvents.readTrimmedString(
      release["html_url"],
      MAX_RELEASE_BODY_LENGTH,
    );
    const repositoryObj: JSONObject | undefined = payload["repository"] as
      | JSONObject
      | undefined;
    const repositoryUrl: string | undefined =
      GitHubWebhookEvents.readTrimmedString(
        repositoryObj?.["html_url"],
        MAX_RELEASE_BODY_LENGTH,
      );

    const pullRequestNumbers: Array<number> =
      GitHubWebhookEvents.extractLinkedPullRequestNumbers({
        texts: [body, name],
      });

    const publishedAt: Date | undefined = GitHubWebhookEvents.readIsoDate(
      release["published_at"] ?? release["created_at"],
    );

    return {
      action,
      tagName,
      name,
      ...(body ? { body } : {}),
      prerelease,
      ...(targetCommitish ? { targetCommitish } : {}),
      ...(commitSha ? { commitSha } : {}),
      ...(branch ? { branch } : {}),
      ...(releaseId !== undefined ? { releaseId } : {}),
      ...(htmlUrl ? { htmlUrl } : {}),
      ...(repositoryUrl ? { repositoryUrl } : {}),
      pullRequestNumbers,
      ...(publishedAt ? { publishedAt } : {}),
    };
  }

  public static buildDeploymentStatusChangeEntry(data: {
    repository: GitHubWebhookRepository;
    deploymentStatus: GitHubWebhookDeploymentStatus;
    deliveryId?: string | undefined;
    fallbackTime: Date;
  }): ParsedChangeEventEntry {
    const { repository, deploymentStatus } = data;
    const repoName: string = repository.repositoryName;
    const version: string =
      deploymentStatus.version ||
      deploymentStatus.ref ||
      shortCommitSha(deploymentStatus.commitSha);
    const envSuffix: string = deploymentStatus.environment
      ? ` in ${deploymentStatus.environment}`
      : "";

    const status: ChangeEventStatus =
      deploymentStatus.state === "success"
        ? ChangeEventStatus.Succeeded
        : deploymentStatus.state === "inactive"
          ? ChangeEventStatus.Cancelled
          : ChangeEventStatus.Failed;

    const eventType: ChangeEventType = deploymentStatus.isRollback
      ? ChangeEventType.Rollback
      : ChangeEventType.Deployment;

    let title: string;

    if (deploymentStatus.state === "success") {
      title = deploymentStatus.isRollback
        ? `Rolled back ${repoName} to ${version}${envSuffix}`
        : `Deployed ${repoName} ${version}${envSuffix}`;
    } else if (deploymentStatus.state === "inactive") {
      title = `Deployment deactivated for ${repoName} ${version}${envSuffix}`;
    } else {
      title = `Deployment failed for ${repoName} ${version}${envSuffix}`;
    }

    const attributes: Dictionary<string> = {
      [ChangeEventAttribute.Source]: ChangeEventSource.GitHub,
      [ChangeEventAttribute.Status]: status,
      [ChangeEventAttribute.ServiceVersion]: version,
      [ChangeEventAttribute.CommitSha]: deploymentStatus.commitSha,
      [ChangeEventAttribute.GitHubDeploymentState]: deploymentStatus.state,
      [ChangeEventAttribute.RepositoryUrl]:
        deploymentStatus.repositoryUrl ||
        `https://github.com/${repository.organizationName}/${repository.repositoryName}`,
    };

    if (deploymentStatus.isRollback) {
      attributes[ChangeEventAttribute.IsRollback] = "true";
    }

    if (deploymentStatus.previousCommitSha) {
      attributes[ChangeEventAttribute.PreviousCommitSha] =
        deploymentStatus.previousCommitSha;
    }

    if (
      deploymentStatus.ref &&
      !FLEXIBLE_COMMIT_SHA_PATTERN.test(deploymentStatus.ref)
    ) {
      attributes[ChangeEventAttribute.Branch] = deploymentStatus.ref;
    }

    if (deploymentStatus.environment) {
      attributes[ChangeEventAttribute.Environment] =
        deploymentStatus.environment;
    }

    if (deploymentStatus.pullRequestNumbers.length > 0) {
      attributes[ChangeEventAttribute.PullRequest] =
        deploymentStatus.pullRequestNumbers.join(",");
    }

    const releaseUrl: string | undefined =
      deploymentStatus.targetUrl || deploymentStatus.environmentUrl;

    if (releaseUrl) {
      attributes[ChangeEventAttribute.ReleaseUrl] = releaseUrl;
    }

    if (deploymentStatus.deploymentId !== undefined) {
      attributes[ChangeEventAttribute.GitHubDeploymentId] = String(
        deploymentStatus.deploymentId,
      );
    }

    if (data.deliveryId) {
      attributes[ChangeEventAttribute.GitHubDeliveryId] = data.deliveryId;
    }

    const description: string =
      deploymentStatus.description ||
      `GitHub deployment status "${deploymentStatus.state}" for ${repository.organizationName}/${repoName} (${version}, commit ${shortCommitSha(deploymentStatus.commitSha)})${envSuffix}.`;

    return {
      time: deploymentStatus.createdAt || data.fallbackTime,
      eventType,
      title,
      description,
      attributes,
    };
  }

  public static buildReleaseChangeEntry(data: {
    repository: GitHubWebhookRepository;
    release: GitHubWebhookReleaseEvent;
    deliveryId?: string | undefined;
    fallbackTime: Date;
  }): ParsedChangeEventEntry {
    const { repository, release } = data;
    const repoName: string = repository.repositoryName;

    const attributes: Dictionary<string> = {
      [ChangeEventAttribute.Source]: ChangeEventSource.GitHub,
      [ChangeEventAttribute.Status]: ChangeEventStatus.Succeeded,
      [ChangeEventAttribute.ServiceVersion]: release.tagName,
      [ChangeEventAttribute.ReleaseTag]: release.tagName,
      [ChangeEventAttribute.RepositoryUrl]:
        release.repositoryUrl ||
        `https://github.com/${repository.organizationName}/${repository.repositoryName}`,
    };

    if (release.commitSha) {
      attributes[ChangeEventAttribute.CommitSha] = release.commitSha;
    }

    if (release.branch) {
      attributes[ChangeEventAttribute.Branch] = release.branch;
    }

    if (release.pullRequestNumbers.length > 0) {
      attributes[ChangeEventAttribute.PullRequest] =
        release.pullRequestNumbers.join(",");
    }

    if (release.htmlUrl) {
      attributes[ChangeEventAttribute.ReleaseUrl] = release.htmlUrl;
    }

    if (release.releaseId !== undefined) {
      attributes[ChangeEventAttribute.GitHubReleaseId] = String(
        release.releaseId,
      );
    }

    if (data.deliveryId) {
      attributes[ChangeEventAttribute.GitHubDeliveryId] = data.deliveryId;
    }

    const title: string = `Released ${repoName} ${release.tagName}`;
    const description: string =
      release.body ||
      `GitHub release ${release.name} (${release.tagName}) ${release.action} for ${repository.organizationName}/${repoName}.`;

    return {
      time: release.publishedAt || data.fallbackTime,
      eventType: ChangeEventType.Deployment,
      title,
      description,
      attributes,
    };
  }

  private static readTrimmedString(
    value: unknown,
    maxLength: number,
  ): string | undefined {
    if (typeof value !== "string") {
      return undefined;
    }

    const trimmed: string = value.trim();

    if (!trimmed) {
      return undefined;
    }

    return trimmed.slice(0, maxLength);
  }

  private static readPositiveInteger(value: unknown): number | undefined {
    if (typeof value === "number" && Number.isSafeInteger(value) && value > 0) {
      return value;
    }

    return undefined;
  }

  private static readIsoDate(value: unknown): Date | undefined {
    if (typeof value !== "string" || value.trim() === "") {
      return undefined;
    }

    const parsed: Date = new Date(value);

    return Number.isNaN(parsed.getTime()) ? undefined : parsed;
  }

  private static extractLinkedPullRequestNumbers(data: {
    payloadContainer?: JSONObject | undefined;
    texts?: Array<string | undefined> | undefined;
  }): Array<number> {
    const numbers: Set<number> = new Set<number>();

    const addNumber: (candidate: unknown) => void = (
      candidate: unknown,
    ): void => {
      if (numbers.size >= MAX_PULL_REQUESTS_ON_RELEASE) {
        return;
      }

      if (
        typeof candidate === "number" &&
        Number.isSafeInteger(candidate) &&
        candidate > 0
      ) {
        numbers.add(candidate);
        return;
      }

      if (
        typeof candidate === "string" &&
        DIGITS_ONLY_PATTERN.test(candidate.trim())
      ) {
        const parsed: number = Number(candidate.trim());

        if (Number.isSafeInteger(parsed) && parsed > 0) {
          numbers.add(parsed);
        }
      }
    };

    if (data.payloadContainer) {
      const list: unknown = data.payloadContainer["pull_requests"];

      if (Array.isArray(list)) {
        for (const item of list) {
          if (item && typeof item === "object" && !Array.isArray(item)) {
            addNumber((item as JSONObject)["number"]);
          } else {
            addNumber(item);
          }
        }
      }

      addNumber(data.payloadContainer["pull_request_number"]);
      addNumber(data.payloadContainer["pullRequestNumber"]);
      addNumber(data.payloadContainer["pr"]);
    }

    for (const text of data.texts || []) {
      if (!text) {
        continue;
      }

      for (const match of text.matchAll(LINKED_PR_PATTERN)) {
        addNumber(match[1] ?? match[2]);
      }
    }

    return Array.from(numbers);
  }
}
