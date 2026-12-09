import Execute from "../../Execute";
import logger from "../../Logger";
import HostedCodeRepository from "../HostedCodeRepository/HostedCodeRepository";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import URL from "../../../../Types/API/URL";
import Headers from "../../../../Types/API/Headers";
import PullRequest from "../../../../Types/CodeRepository/PullRequest";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import FixPullRequestCiStatus, {
  FixPullRequestCiCheckRunCounts,
  FixPullRequestCiStatusHelper,
} from "../../../../Types/AI/FixPullRequestCiStatus";
import OneUptimeDate from "../../../../Types/Date";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import API from "../../../../Utils/API";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import {
  GitHubAppClientId,
  GitHubAppClientSecret,
  GitHubAppId,
  GitHubAppPrivateKey,
  GitHubAppWebhookSecret,
} from "../../../EnvironmentConfig";
import BadDataException from "../../../../Types/Exception/BadDataException";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import ArrayUtil from "../../../../Utils/Array";
import * as crypto from "crypto";
import {
  CodeHostFileExpected,
  CodeHostReviewerRequestResult,
} from "../CodeHost/CodeHostTypes";
import CodeHostFilesMovedError from "../CodeHost/CodeHostFilesMovedError";
import CodeHostText from "../CodeHost/CodeHostText";
import CiFailureLogSanitizer, {
  CiFailureSection,
  DEFAULT_CI_FAILURE_SUMMARY_MAX_CHARS,
  DEFAULT_CI_LOG_TAIL_MAX_CHARS,
  DEFAULT_CI_LOG_TAIL_MAX_LINES,
} from "../../AI/CodeFix/CiFailureLogSanitizer";

/**
 * Error thrown when a GitHub App installation is no longer valid (e.g., uninstalled from GitHub)
 */
export class GitHubInstallationNotFoundError extends BadDataException {
  public constructor() {
    super(
      "GitHub App installation not found. The app may have been uninstalled from GitHub. Please reconnect with GitHub to reinstall the app.",
    );
  }
}

export interface GitHubRepository {
  id: number;
  name: string;
  fullName: string;
  private: boolean;
  htmlUrl: string;
  description: string | null;
  defaultBranch: string;
  ownerLogin: string;
}

export interface GitHubInstallationToken {
  token: string;
  expiresAt: Date;
}

// An installation of this GitHub App, as a user's access token sees it.
export interface GitHubUserInstallation {
  installationId: string;
  // The account the app is installed on.
  accountLogin: string;
  accountId: number | null;
  // "User" or "Organization".
  accountType: string;
}

// Check-run counts for one ref plus the rolled-up conclusion.
export interface GitHubCheckRunsSummary extends FixPullRequestCiCheckRunCounts {
  conclusion: FixPullRequestCiStatus;
}

// One check-run annotation pointing at a file/line failure (lint, typecheck, test).
export interface GitHubCheckRunAnnotation {
  path: string;
  startLine: number;
  endLine: number;
  annotationLevel: string;
  message: string;
  title?: string | undefined;
}

// Bounded, redacted failure details extracted from a failing GitHub check run.
export interface GitHubFailingCheckDetail {
  id: number;
  name: string;
  conclusion: string;
  headSha?: string | undefined;
  htmlUrl?: string | undefined;
  appSlug?: string | undefined;
  outputTitle?: string | undefined;
  outputSummary?: string | undefined;
  outputText?: string | undefined;
  annotations: Array<GitHubCheckRunAnnotation>;
  logTail?: string | undefined;
}

// Bounded, redacted failure details from a failing GitHub Actions workflow job.
export interface GitHubFailingJobLog {
  jobId: number;
  name: string;
  conclusion: string;
  htmlUrl?: string | undefined;
  failedSteps: Array<string>;
  logTail?: string | undefined;
}

// Combined failing checks & job log summary ready for CI failure auto-repair.
export interface GitHubFailingChecksReport {
  headSha?: string | undefined;
  failingCheckNames: Array<string>;
  failingChecks: Array<GitHubFailingCheckDetail>;
  failingJobs: Array<GitHubFailingJobLog>;
  summaryText: string;
}

const MAX_FAILING_CHECKS_TO_INSPECT: number = 5;
const MAX_ANNOTATIONS_PER_CHECK: number = 20;
const MAX_FAILING_ACTIONS_JOBS: number = 3;
const MAX_ACTIONS_JOB_LOG_BYTES: number = 2 * 1024 * 1024;
const ACTIONS_LOG_TIMEOUT_MS: number = 15_000;
const REPAIRABLE_CHECK_RUN_CONCLUSIONS: ReadonlyArray<string> = [
  "failure",
  "timed_out",
  "startup_failure",
];

// One file's contents read over the Contents API (no clone).
export interface GitHubFileContent {
  content: string;
  filePath: string;
  sizeInBytes: number;
  totalLines: number;
  htmlUrl: string;
  // The file's git blob SHA, which GitHub answers with its contents.
  blobSha?: string | undefined;
  // Set when a commit-pinned lookup was requested: the ref actually read.
  ref?: string | undefined;
  // True when read from the requested commitSha rather than fallback branchName.
  isCommitPinned?: boolean | undefined;
}

// One repository tree read with the ref that actually answered it.
export interface GitHubRepositoryTreePathsResult {
  paths: Array<string>;
  ref: string;
  isCommitPinned: boolean;
}

/*
 * What is at a path on a branch (getFileBlobShas): the git blob SHA of the
 * file there, null where there is none - or why it could not be read.
 */
export type GitHubFileBlob =
  | { filePath: string; blobSha: string | null }
  | { filePath: string; failure: string };

// How many paths getFileBlobShas reads at once.
const FILE_BLOB_READS_AT_ONCE: number = 4;

// One branch's head, plus whether GitHub considers it protected.
export interface GitHubBranchInfo {
  name: string;
  headSha: string;
  isProtected: boolean;
}

// A file to write in a commit. content is the FULL new file body.
export interface GitHubFileChange {
  filePath: string;
  content: string;
}

// One entry of a git tree: its mode, its type ("blob", "tree", "commit") and its object's SHA.
interface GitHubTreeEntry {
  mode: string;
  type: string;
  sha: string;
}

interface GitHubTreeEntries {
  entries: Map<string, GitHubTreeEntry>;
  // GitHub left some entries out: the tree has more than it lists at once.
  isTruncated: boolean;
}

export interface GitHubCommitResult {
  commitSha: string;
  branchName: string;
  htmlUrl: string;
}

// A code fix's pull request OneUptime opened, or found open (openFixPullRequest).
export interface GitHubOpenedFixPullRequest {
  id: number;
  number: number;
  htmlUrl: string;
  title: string;
  // False when GitHub said one was open for the branch already, and this is it.
  isNew: boolean;
  // GitHub login of the PR author, when returned by the API (used to exclude self-review requests).
  authorLogin?: string | undefined;
}

// The commit a pull request merged as: a full or abbreviated SHA.
const MERGE_COMMIT_SHA: RegExp = /^[0-9a-f]{7,64}$/i;

// What a branch's ref starts with, in the refs GitHub lists.
const BRANCH_REF_PREFIX: string = "refs/heads/";

// A pull request's state, with its merge commit and time once merged.
export interface GitHubPullRequestMerge {
  state: PullRequestState;
  mergeCommitSha?: string | undefined;
  mergedAt?: Date | undefined;
}

export default class GitHubUtil extends HostedCodeRepository {
  private getPullRequestFromJSONObject(data: {
    pullRequest: JSONObject;
    organizationName: string;
    repositoryName: string;
  }): PullRequest {
    let pullRequestState: PullRequestState =
      data.pullRequest["state"] === "open"
        ? PullRequestState.Open
        : PullRequestState.Closed;

    if (data.pullRequest["merged_at"]) {
      pullRequestState = PullRequestState.Merged;
    }

    return {
      pullRequestId: data.pullRequest["id"] as number,
      pullRequestNumber: data.pullRequest["number"] as number,
      title: data.pullRequest["title"] as string,
      body: data.pullRequest["body"] as string,
      url: URL.fromString(data.pullRequest["url"] as string),
      state: pullRequestState,
      createdAt: OneUptimeDate.fromString(
        data.pullRequest["created_at"] as string,
      ),
      updatedAt: OneUptimeDate.fromString(
        data.pullRequest["updated_at"] as string,
      ),
      repoOrganizationName: data.organizationName,
      repoName: data.repositoryName,
      headRefName:
        data.pullRequest["head"] &&
        (data.pullRequest["head"] as JSONObject)["ref"]
          ? ((data.pullRequest["head"] as JSONObject)["ref"] as string)
          : "",
    };
  }

  @CaptureSpan()
  public async getPullRequestByNumber(data: {
    organizationName: string;
    repositoryName: string;
    pullRequestId: string;
  }): Promise<PullRequest> {
    const gitHubToken: string = this.authToken;

    const url: URL = URL.fromString(
      `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/pulls/${data.pullRequestId}`,
    );

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: url,
      data: {},
      headers: {
        Authorization: `Bearer ${gitHubToken}`,
        Accept: "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
      },
    });

    if (result instanceof HTTPErrorResponse) {
      throw result;
    }

    return this.getPullRequestFromJSONObject({
      pullRequest: result.data,
      organizationName: data.organizationName,
      repositoryName: data.repositoryName,
    });
  }

  private async getPullRequestsByPage(data: {
    organizationName: string;
    repositoryName: string;
    pullRequestState: PullRequestState;
    baseBranchName: string;
    page: number;
  }): Promise<Array<PullRequest>> {
    const gitHubToken: string = this.authToken;

    const url: URL = URL.fromString(
      `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/pulls?base=${data.baseBranchName}&state=${data.pullRequestState}&per_page=100&page=${data.page}`,
    );

    const result: HTTPErrorResponse | HTTPResponse<JSONArray> = await API.get({
      url: url,
      data: {},
      headers: {
        Authorization: `Bearer ${gitHubToken}`,
        Accept: "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
      },
    });

    if (result instanceof HTTPErrorResponse) {
      throw result;
    }

    const pullRequests: Array<PullRequest> = result.data.map(
      (pullRequest: JSONObject) => {
        return this.getPullRequestFromJSONObject({
          pullRequest: pullRequest,
          organizationName: data.organizationName,
          repositoryName: data.repositoryName,
        });
      },
    );

    return pullRequests;
  }

  @CaptureSpan()
  public override async getPullRequests(data: {
    pullRequestState: PullRequestState;
    baseBranchName: string;
    organizationName: string;
    repositoryName: string;
  }): Promise<Array<PullRequest>> {
    const allPullRequests: Array<PullRequest> = [];

    let page: number = 1;

    let pullRequests: Array<PullRequest> = await this.getPullRequestsByPage({
      organizationName: data.organizationName,
      repositoryName: data.repositoryName,
      pullRequestState: data.pullRequestState,
      baseBranchName: data.baseBranchName,
      page: page,
    });

    /*
     * Fetch all pull requests by paginating through the results
     * 100 pull requests per page is the limit of the GitHub API
     */
    while (pullRequests.length === page * 100 || page === 1) {
      pullRequests = await this.getPullRequestsByPage({
        organizationName: data.organizationName,
        repositoryName: data.repositoryName,
        pullRequestState: data.pullRequestState,
        baseBranchName: data.baseBranchName,
        page: page,
      });
      page++;
      allPullRequests.push(...pullRequests);
    }

    return allPullRequests;
  }

  @CaptureSpan()
  public override async addRemote(data: {
    remoteName: string;
    organizationName: string;
    repositoryName: string;
  }): Promise<void> {
    const url: URL = URL.fromString(
      `https://github.com/${data.organizationName}/${data.repositoryName}.git`,
    );

    logger.debug(
      `Adding remote '${data.remoteName}' for ${data.organizationName}/${data.repositoryName}`,
    );

    const result: string = await Execute.executeCommandFile({
      command: "git",
      args: ["remote", "add", data.remoteName, url.toString()],
      cwd: process.cwd(),
    });

    logger.debug(result);
  }

  @CaptureSpan()
  public override async pushChanges(data: {
    branchName: string;
    organizationName: string;
    repositoryName: string;
    repoPath: string;
  }): Promise<void> {
    const branchName: string = data.branchName;

    const username: string = this.username;
    const password: string = this.authToken;

    logger.debug(
      "Pushing changes to remote repository with username: " + username,
    );

    const encodedUsername: string = encodeURIComponent(username);
    const encodedPassword: string = encodeURIComponent(password);
    const remoteUrl: string = `https://${encodedUsername}:${encodedPassword}@github.com/${data.organizationName}/${data.repositoryName}.git`;

    logger.debug(
      `Pushing branch '${branchName}' to ${data.organizationName}/${data.repositoryName}`,
    );

    const result: string = await Execute.executeCommandFile({
      command: "git",
      args: ["push", "-u", remoteUrl, branchName],
      cwd: data.repoPath,
    });

    logger.debug(result);
  }

  @CaptureSpan()
  public override async createPullRequest(data: {
    baseBranchName: string;
    headBranchName: string;
    organizationName: string;
    repositoryName: string;
    title: string;
    body: string;
  }): Promise<PullRequest> {
    const gitHubToken: string = this.authToken;

    const url: URL = URL.fromString(
      `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/pulls`,
    );

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.post(
      {
        url: url,
        data: {
          base: data.baseBranchName,
          head: data.headBranchName,
          title: data.title,
          body: data.body,
        },
        headers: {
          Authorization: `Bearer ${gitHubToken}`,
          Accept: "application/vnd.github+json",
          "X-GitHub-Api-Version": "2022-11-28",
        },
      },
    );

    if (result instanceof HTTPErrorResponse) {
      throw result;
    }

    return this.getPullRequestFromJSONObject({
      pullRequest: result.data,
      organizationName: data.organizationName,
      repositoryName: data.repositoryName,
    });
  }

  // GitHub App Authentication Methods

  /**
   * Generates a JWT for GitHub App authentication
   * @returns JWT string valid for 10 minutes
   */
  @CaptureSpan()
  public static generateAppJWT(): string {
    if (!GitHubAppId) {
      throw new BadDataException(
        "GITHUB_APP_ID environment variable is not set",
      );
    }

    if (!GitHubAppPrivateKey) {
      throw new BadDataException(
        "GITHUB_APP_PRIVATE_KEY environment variable is not set",
      );
    }

    const now: number = Math.floor(Date.now() / 1000);
    const payload: JSONObject = {
      iat: now - 60, // Issued at time (60 seconds in the past to allow for clock drift)
      exp: now + 600, // Expiration time (10 minutes from now)
      iss: GitHubAppId,
    };

    // Create JWT header
    const header: JSONObject = {
      alg: "RS256",
      typ: "JWT",
    };

    const encodedHeader: string = Buffer.from(JSON.stringify(header)).toString(
      "base64url",
    );
    const encodedPayload: string = Buffer.from(
      JSON.stringify(payload),
    ).toString("base64url");

    const signatureInput: string = `${encodedHeader}.${encodedPayload}`;

    // Sign with private key
    const sign: crypto.Sign = crypto.createSign("RSA-SHA256");
    sign.update(signatureInput);
    const signature: string = sign.sign(GitHubAppPrivateKey, "base64url");

    return `${signatureInput}.${signature}`;
  }

  /**
   * Gets an installation access token for a GitHub App installation
   * @param installationId - The GitHub App installation ID
   * @param options - Optional configuration for the token
   * @param options.permissions - Specific permissions to request for the token
   * @returns Installation token and expiration date
   */
  @CaptureSpan()
  public static async getInstallationAccessToken(
    installationId: string,
    options?: {
      permissions?: {
        contents?: "read" | "write";
        pull_requests?: "read" | "write";
        /*
         * Issue READ/WRITE for the interactive app: GitHub routes pull
         * request CONVERSATION comments through the issues API, so posting
         * the app's acknowledgement on a pull request needs this scope just
         * as much as answering a mention on an issue does.
         */
        issues?: "read" | "write";
        /*
         * Check-run READ access for the Tier 1 CI verification sweep, and
         * WRITE for a production review's check run. The GitHub App must
         * have the "Checks" permission configured, and the installation
         * must have accepted it, or requesting this scope fails with 422 —
         * callers that can degrade (the PR sync sweep, the review's check)
         * go on without it.
         */
        checks?: "read" | "write";
        // Optional Actions read access for fetching failing workflow job logs.
        actions?: "read" | "write";
        metadata?: "read";
      };
      /*
       * The repositories the token reaches, by name or by id. Left out,
       * the token reaches every repository the installation does - an
       * organization's whole GitHub on an "All repositories" install.
       */
      repositories?: Array<string> | undefined;
      repositoryIds?: Array<number> | undefined;
    },
  ): Promise<GitHubInstallationToken> {
    const jwt: string = GitHubUtil.generateAppJWT();

    const url: URL = URL.fromString(
      `https://api.github.com/app/installations/${installationId}/access_tokens`,
    );

    // Build request data with optional permissions
    const requestData: JSONObject = {};

    if (options?.permissions) {
      requestData["permissions"] = options.permissions;
    }

    if (options?.repositories && options.repositories.length > 0) {
      requestData["repositories"] = options.repositories;
    }

    if (options?.repositoryIds && options.repositoryIds.length > 0) {
      requestData["repository_ids"] = options.repositoryIds;
    }

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.post(
      {
        url: url,
        data: requestData,
        headers: {
          Authorization: `Bearer ${jwt}`,
          Accept: "application/vnd.github+json",
          "X-GitHub-Api-Version": "2022-11-28",
        },
      },
    );

    if (result instanceof HTTPErrorResponse) {
      // Check if this is a permission error and provide helpful message
      const errorMessage: string =
        (result.data as JSONObject)?.["message"]?.toString() || "";

      // Check if the installation is not found (404) - this means the app was uninstalled from GitHub
      if (result.statusCode === 404) {
        logger.error(
          `GitHub App installation not found (ID: ${installationId}). ` +
            `The app may have been uninstalled from GitHub. User needs to reinstall the app.`,
        );
        throw new GitHubInstallationNotFoundError();
      }

      if (
        errorMessage.includes("permissions") ||
        result.statusCode === 403 ||
        result.statusCode === 422
      ) {
        logger.error(
          `GitHub App permission error: ${errorMessage}. ` +
            `Please ensure the GitHub App is configured with the required permissions ` +
            `(contents: write, pull_requests: write, metadata: read; checks: read for CI verification) in the GitHub App settings.`,
        );
      }

      throw result;
    }

    return {
      token: result.data["token"] as string,
      expiresAt: OneUptimeDate.fromString(result.data["expires_at"] as string),
    };
  }

  /*
   * A token for ONE repository of an installation, with these permissions:
   * what a Runner is handed to clone a repository, push a fix to a branch
   * and open its pull request. A token minted without naming the repository
   * would reach every repository the installation does (an organization's
   * whole GitHub, on an "All repositories" install), the ones that pick
   * another Runner and the ones never connected to OneUptime included.
   *
   * The repository is named first. A repository renamed on GitHub after it
   * was connected keeps its old name in OneUptime, and GitHub refuses a
   * token for a name the installation no longer has (422): the repository's
   * id is then read under the old name (GitHub answers it with the
   * repository it now names), with a token that can read metadata alone,
   * which never leaves the server, and the token is minted for that id.
   * Either way the token reaches that one repository, or none is minted.
   */
  @CaptureSpan()
  public static async getRepositoryAccessToken(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    permissions: {
      contents?: "read" | "write";
      pull_requests?: "read" | "write";
      issues?: "read" | "write";
      checks?: "read" | "write";
      actions?: "read" | "write";
      metadata?: "read";
    };
  }): Promise<GitHubInstallationToken> {
    try {
      return await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: data.permissions,
        repositories: [data.repositoryName],
      });
    } catch (error) {
      if (!(error instanceof HTTPErrorResponse) || error.statusCode !== 422) {
        throw error;
      }

      const repositoryId: number | null =
        await GitHubUtil.findInstallationRepositoryId({
          installationId: data.installationId,
          organizationName: data.organizationName,
          repositoryName: data.repositoryName,
        });

      if (repositoryId === null) {
        throw error;
      }

      return await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: data.permissions,
        repositoryIds: [repositoryId],
      });
    }
  }

  /*
   * The id of the repository GitHub answers for this name, as the
   * installation reads it - following a rename, as GitHub does - or null
   * when the installation cannot read it.
   */
  @CaptureSpan()
  public static async findInstallationRepositoryId(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
  }): Promise<number | null> {
    const metadataToken: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: { metadata: "read" },
      });

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: URL.fromString(
        `https://api.github.com/repos/${encodeURIComponent(
          data.organizationName,
        )}/${encodeURIComponent(data.repositoryName)}`,
      ),
      headers: GitHubUtil.buildApiHeaders(metadataToken.token),
    });

    if (result instanceof HTTPErrorResponse) {
      return null;
    }

    const id: unknown = result.data["id"];

    return typeof id === "number" && Number.isInteger(id) && id > 0 ? id : null;
  }

  /*
   * Maps GitHub's pull-request JSON to our PullRequestState. GitHub reports
   * merged PRs as state "closed" with merged_at set — merged must be checked
   * first or every merge counts as a plain close.
   */
  public static mapGitHubPullRequestToState(
    pullRequest: JSONObject,
  ): PullRequestState {
    if (pullRequest["merged_at"] || pullRequest["merged"] === true) {
      return PullRequestState.Merged;
    }

    if (pullRequest["state"] === "closed") {
      return PullRequestState.Closed;
    }

    return PullRequestState.Open;
  }

  /*
   * A pull request's state, and - once merged - the commit GitHub merged it
   * as and when. The commit is what a deploy must contain for the fix to be
   * in production (FixProductionVerifier).
   */
  public static readPullRequestMerge(
    pullRequest: JSONObject,
  ): GitHubPullRequestMerge {
    const state: PullRequestState =
      GitHubUtil.mapGitHubPullRequestToState(pullRequest);

    if (state !== PullRequestState.Merged) {
      return { state };
    }

    const mergeCommitSha: unknown = pullRequest["merge_commit_sha"];
    const mergedAtText: unknown = pullRequest["merged_at"];
    const mergedAt: Date | undefined =
      typeof mergedAtText === "string" &&
      !Number.isNaN(new Date(mergedAtText).getTime())
        ? new Date(mergedAtText)
        : undefined;

    return {
      state,
      ...(typeof mergeCommitSha === "string" &&
      MERGE_COMMIT_SHA.test(mergeCommitSha)
        ? { mergeCommitSha }
        : {}),
      ...(mergedAt ? { mergedAt } : {}),
    };
  }

  // Fetches the current state of one pull request via the GitHub App installation.
  @CaptureSpan()
  public static async getPullRequestState(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    pullRequestNumber: number;
  }): Promise<PullRequestState> {
    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: {
          pull_requests: "read",
          metadata: "read",
        },
      });

    return GitHubUtil.getPullRequestStateWithToken({
      token: tokenData.token,
      organizationName: data.organizationName,
      repositoryName: data.repositoryName,
      pullRequestNumber: data.pullRequestNumber,
    });
  }

  /*
   * Same as getPullRequestState but with a pre-minted installation token, so
   * callers syncing many PRs in one repository can reuse a single token.
   */
  @CaptureSpan()
  public static async getPullRequestStateWithToken(data: {
    token: string;
    organizationName: string;
    repositoryName: string;
    pullRequestNumber: number;
  }): Promise<PullRequestState> {
    const url: URL = URL.fromString(
      `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/pulls/${data.pullRequestNumber}`,
    );

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: url,
      headers: {
        Authorization: `Bearer ${data.token}`,
        Accept: "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
      },
    });

    if (result instanceof HTTPErrorResponse) {
      throw result;
    }

    return GitHubUtil.mapGitHubPullRequestToState(result.data);
  }

  /*
   * A pull request's state, and once merged its merge commit and time,
   * through the GitHub App installation: what OneUptime follows a pull
   * request a person linked to a security case by (#10604).
   */
  @CaptureSpan()
  public static async getPullRequestMerge(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    pullRequestNumber: number;
  }): Promise<GitHubPullRequestMerge> {
    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: {
          pull_requests: "read",
          metadata: "read",
        },
      });

    return GitHubUtil.getPullRequestMergeWithToken({
      token: tokenData.token,
      organizationName: data.organizationName,
      repositoryName: data.repositoryName,
      pullRequestNumber: data.pullRequestNumber,
    });
  }

  // getPullRequestStateWithToken, with the merge commit and time once merged.
  @CaptureSpan()
  public static async getPullRequestMergeWithToken(data: {
    token: string;
    organizationName: string;
    repositoryName: string;
    pullRequestNumber: number;
  }): Promise<GitHubPullRequestMerge> {
    const url: URL = URL.fromString(
      `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/pulls/${data.pullRequestNumber}`,
    );

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: url,
      headers: {
        Authorization: `Bearer ${data.token}`,
        Accept: "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
      },
    });

    if (result instanceof HTTPErrorResponse) {
      throw result;
    }

    return GitHubUtil.readPullRequestMerge(result.data);
  }

  /*
   * Check-run conclusions that count as PASSING when the run completes.
   * "success" is obvious; "neutral" and "skipped" are conventionally passing
   * (GitHub itself treats both as success for required checks). EVERYTHING
   * else — failure, timed_out, cancelled, action_required, stale,
   * startup_failure, or any future conclusion we have never seen — counts as
   * FAILED: per gate G9 an unknown conclusion must read as unverified, never
   * verified.
   */
  private static readonly passingCheckRunConclusions: Array<string> = [
    "success",
    "neutral",
    "skipped",
  ];

  /*
   * Counts a ref's check runs and rolls them into one conclusion
   * (Tier 1 CI verification: we READ the customer's CI, we never re-run or
   * gate it). A check run is pending until its status is "completed";
   * roll-up order (no runs -> NoCiConfigured, any pending -> Pending, any
   * failed -> Red, else Green) lives in FixPullRequestCiStatusHelper.
   */
  public static summarizeCheckRuns(
    checkRuns: JSONArray,
  ): GitHubCheckRunsSummary {
    let completed: number = 0;
    let failed: number = 0;
    let pending: number = 0;

    for (const checkRun of checkRuns) {
      const run: JSONObject = checkRun as JSONObject;

      if (run["status"] !== "completed") {
        pending++;
        continue;
      }

      completed++;

      if (
        !GitHubUtil.passingCheckRunConclusions.includes(
          String(run["conclusion"]),
        )
      ) {
        failed++;
      }
    }

    const counts: FixPullRequestCiCheckRunCounts = {
      total: checkRuns.length,
      completed: completed,
      failed: failed,
      pending: pending,
    };

    return {
      ...counts,
      conclusion: FixPullRequestCiStatusHelper.rollUpConclusion(counts),
    };
  }

  /*
   * Fetches the check runs for a ref (the PR's head branch) via the GitHub
   * App and rolls them up into one conclusion. Requires the App to have
   * "Checks: Read-only" — the token is minted with checks: read.
   */
  @CaptureSpan()
  public static async getCheckRunsConclusion(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    headRefName: string;
  }): Promise<GitHubCheckRunsSummary> {
    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: {
          checks: "read",
          metadata: "read",
        },
      });

    return GitHubUtil.getCheckRunsConclusionWithToken({
      token: tokenData.token,
      organizationName: data.organizationName,
      repositoryName: data.repositoryName,
      headRefName: data.headRefName,
    });
  }

  /*
   * Same as getCheckRunsConclusion but with a pre-minted installation token
   * (which must carry checks: read), so callers sweeping many PRs can reuse
   * a single token per installation — the SyncPullRequestStates idiom.
   */
  @CaptureSpan()
  public static async getCheckRunsConclusionWithToken(data: {
    token: string;
    organizationName: string;
    repositoryName: string;
    headRefName: string;
  }): Promise<GitHubCheckRunsSummary> {
    const allCheckRuns: JSONArray = [];
    let page: number = 1;
    let hasMore: boolean = true;

    while (hasMore) {
      /*
       * GET commits/{ref}/check-runs resolves a branch name to its latest
       * commit and returns the latest check run per check name
       * (filter=latest is the API default) — exactly the conclusion a
       * reviewer sees on the PR.
       */
      const url: URL = URL.fromString(
        `https://api.github.com/repos/${data.organizationName}/${
          data.repositoryName
        }/commits/${encodeURIComponent(
          data.headRefName,
        )}/check-runs?per_page=100&page=${page}`,
      );

      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get({
          url: url,
          headers: {
            Authorization: `Bearer ${data.token}`,
            Accept: "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
          },
        });

      if (result instanceof HTTPErrorResponse) {
        throw result;
      }

      const checkRuns: JSONArray =
        (result.data["check_runs"] as JSONArray) || [];
      allCheckRuns.push(...checkRuns);

      hasMore = checkRuns.length === 100;
      page++;
    }

    return GitHubUtil.summarizeCheckRuns(allCheckRuns);
  }

  /*
   * Strict allowlist for GitHub Actions job log 302 redirect targets. GitHub
   * redirects /actions/jobs/{id}/logs to a pre-signed blob URL on GitHub or
   * Azure Blob Storage; validating the host before fetching without the
   * Authorization header prevents both token leakage and SSRF.
   */
  public static isAllowedActionsLogRedirectUrl(locationUrl: string): boolean {
    if (!locationUrl || !locationUrl.trim()) {
      return false;
    }

    let parsed: globalThis.URL;

    try {
      parsed = new globalThis.URL(locationUrl);
    } catch {
      return false;
    }

    if (parsed.protocol !== "https:" || parsed.username || parsed.password) {
      return false;
    }

    const host: string = parsed.hostname.toLowerCase();

    return (
      host === "github.com" ||
      host.endsWith(".github.com") ||
      host.endsWith(".githubusercontent.com") ||
      host.endsWith(".blob.core.windows.net")
    );
  }

  /*
   * Extracts completed, failing check runs from a GitHub check-runs API list
   * (capped and redacted). Excludes passing, cancelled, neutral, and stale
   * checks, and optionally excludes check runs owned by OneUptime's own App.
   */
  public static extractFailingCheckRuns(
    checkRuns: JSONArray,
    options?: {
      maxChecks?: number | undefined;
      excludeAppSlug?: string | null | undefined;
    },
  ): Array<GitHubFailingCheckDetail> {
    const maxChecks: number = Math.max(
      1,
      options?.maxChecks ?? MAX_FAILING_CHECKS_TO_INSPECT,
    );
    const excludeSlug: string | null = options?.excludeAppSlug
      ? options.excludeAppSlug.trim().toLowerCase()
      : null;

    const failing: Array<GitHubFailingCheckDetail> = [];

    for (const entry of checkRuns) {
      const run: JSONObject = entry as JSONObject;

      if (!run || typeof run !== "object") {
        continue;
      }

      if (run["status"] !== "completed") {
        continue;
      }

      const conclusion: string = String(run["conclusion"] || "").toLowerCase();

      if (!REPAIRABLE_CHECK_RUN_CONCLUSIONS.includes(conclusion)) {
        continue;
      }

      const appSlug: string | undefined =
        typeof (run["app"] as JSONObject | undefined)?.["slug"] === "string"
          ? ((run["app"] as JSONObject)["slug"] as string).trim()
          : undefined;

      if (excludeSlug && appSlug && appSlug.toLowerCase() === excludeSlug) {
        continue;
      }

      const id: number = Number(run["id"]);

      if (!Number.isSafeInteger(id) || id <= 0) {
        continue;
      }

      const output: JSONObject | undefined = run["output"] as
        | JSONObject
        | undefined;
      const outputTitle: string | undefined =
        typeof output?.["title"] === "string" && output["title"].trim()
          ? CiFailureLogSanitizer.redactText(output["title"]).trim()
          : undefined;
      const outputSummary: string | undefined =
        typeof output?.["summary"] === "string" && output["summary"].trim()
          ? CiFailureLogSanitizer.extractRedactedLogTail(output["summary"], {
              maxChars: 2_000,
              maxLines: 40,
            }).text
          : undefined;
      const outputText: string | undefined =
        typeof output?.["text"] === "string" && output["text"].trim()
          ? CiFailureLogSanitizer.extractRedactedLogTail(output["text"], {
              maxChars: 3_000,
              maxLines: 60,
            }).text
          : undefined;

      const htmlUrl: string | undefined =
        typeof run["html_url"] === "string" && run["html_url"].trim()
          ? run["html_url"].trim()
          : typeof run["details_url"] === "string" && run["details_url"].trim()
            ? run["details_url"].trim()
            : undefined;

      const name: string =
        (typeof run["name"] === "string" && run["name"].trim()) ||
        `Check #${id}`;

      const headSha: string | undefined =
        typeof run["head_sha"] === "string" && run["head_sha"].trim()
          ? run["head_sha"].trim()
          : undefined;

      failing.push({
        id,
        name: CiFailureLogSanitizer.redactText(name).trim() || `Check #${id}`,
        conclusion,
        ...(headSha ? { headSha } : {}),
        ...(htmlUrl ? { htmlUrl } : {}),
        ...(appSlug ? { appSlug } : {}),
        ...(outputTitle ? { outputTitle } : {}),
        ...(outputSummary ? { outputSummary } : {}),
        ...(outputText ? { outputText } : {}),
        annotations: [],
      });

      if (failing.length >= maxChecks) {
        break;
      }
    }

    return failing;
  }

  /*
   * Reads bounded, redacted annotations for one GitHub check run
   * (requires only `checks: read`). Returns [] on permission or 404 errors.
   */
  @CaptureSpan()
  public static async getCheckRunAnnotationsWithToken(data: {
    token: string;
    organizationName: string;
    repositoryName: string;
    checkRunId: number;
    maxAnnotations?: number | undefined;
  }): Promise<Array<GitHubCheckRunAnnotation>> {
    const maxAnnotations: number = Math.max(
      1,
      Math.min(50, data.maxAnnotations ?? MAX_ANNOTATIONS_PER_CHECK),
    );

    try {
      const url: URL = URL.fromString(
        `https://api.github.com/repos/${encodeURIComponent(
          data.organizationName,
        )}/${encodeURIComponent(
          data.repositoryName,
        )}/check-runs/${Math.floor(data.checkRunId)}/annotations?per_page=${maxAnnotations}`,
      );

      const result: HTTPErrorResponse | HTTPResponse<JSONArray> = await API.get(
        {
          url,
          headers: GitHubUtil.buildApiHeaders(data.token),
          options: {
            timeout: ACTIONS_LOG_TIMEOUT_MS,
            abortAttemptOnTimeout: true,
            skipAuthRefresh: true,
          },
        },
      );

      if (result instanceof HTTPErrorResponse || !Array.isArray(result.data)) {
        return [];
      }

      const annotations: Array<GitHubCheckRunAnnotation> = [];

      for (const entry of result.data as JSONArray) {
        const item: JSONObject = entry as JSONObject;

        if (!item || typeof item !== "object") {
          continue;
        }

        const rawMessage: string =
          typeof item["message"] === "string" ? item["message"] : "";
        const message: string =
          CiFailureLogSanitizer.redactText(rawMessage).trim();

        if (!message) {
          continue;
        }

        const path: string =
          typeof item["path"] === "string" ? item["path"].trim() : "";
        const startLine: number = Number(item["start_line"]) || 0;
        const endLine: number = Number(item["end_line"]) || startLine;
        const annotationLevel: string =
          typeof item["annotation_level"] === "string"
            ? item["annotation_level"].trim()
            : "failure";
        const title: string | undefined =
          typeof item["title"] === "string" && item["title"].trim()
            ? CiFailureLogSanitizer.redactText(item["title"]).trim()
            : undefined;

        annotations.push({
          path,
          startLine,
          endLine,
          annotationLevel,
          message: message.slice(0, 600),
          ...(title ? { title: title.slice(0, 200) } : {}),
        });

        if (annotations.length >= maxAnnotations) {
          break;
        }
      }

      return annotations;
    } catch (error) {
      logger.debug(
        `Could not read annotations for GitHub check run ${data.checkRunId}: ${error}`,
      );
      return [];
    }
  }

  /*
   * Fetches the bounded, redacted tail of one GitHub Actions job log
   * (requires `actions: read`). Follows a single 302 redirect only to an
   * allowlisted GitHub / Azure Blob log host, dropping the Authorization
   * header on the redirected fetch.
   */
  @CaptureSpan()
  public static async getActionsJobLogTailWithToken(data: {
    token: string;
    organizationName: string;
    repositoryName: string;
    jobId: number;
    maxChars?: number | undefined;
    maxLines?: number | undefined;
  }): Promise<string | null> {
    try {
      const url: URL = URL.fromString(
        `https://api.github.com/repos/${encodeURIComponent(
          data.organizationName,
        )}/${encodeURIComponent(
          data.repositoryName,
        )}/actions/jobs/${Math.floor(data.jobId)}/logs`,
      );

      const initial: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get({
          url,
          headers: GitHubUtil.buildApiHeaders(data.token),
          options: {
            doNotFollowRedirects: true,
            maxContentLength: MAX_ACTIONS_JOB_LOG_BYTES,
            timeout: ACTIONS_LOG_TIMEOUT_MS,
            abortAttemptOnTimeout: true,
            skipAuthRefresh: true,
          },
        });

      let rawText: string | null = null;

      if (
        initial.statusCode === 301 ||
        initial.statusCode === 302 ||
        initial.statusCode === 307 ||
        initial.statusCode === 308
      ) {
        const location: string | undefined =
          initial.headers["location"] || initial.headers["Location"];

        if (!location || !GitHubUtil.isAllowedActionsLogRedirectUrl(location)) {
          return null;
        }

        const redirected: HTTPErrorResponse | HTTPResponse<JSONObject> =
          await API.get({
            url: URL.fromString(location),
            headers: {
              Accept: "text/plain",
            },
            options: {
              doNotFollowRedirects: true,
              maxContentLength: MAX_ACTIONS_JOB_LOG_BYTES,
              timeout: ACTIONS_LOG_TIMEOUT_MS,
              abortAttemptOnTimeout: true,
              skipAuthRefresh: true,
            },
          });

        if (redirected instanceof HTTPErrorResponse) {
          return null;
        }

        rawText = GitHubUtil.extractResponseText(redirected);
      } else if (initial instanceof HTTPErrorResponse) {
        return null;
      } else {
        rawText = GitHubUtil.extractResponseText(initial);
      }

      if (!rawText) {
        return null;
      }

      const tail: string = CiFailureLogSanitizer.extractRedactedLogTail(
        rawText,
        {
          maxChars: data.maxChars ?? DEFAULT_CI_LOG_TAIL_MAX_CHARS,
          maxLines: data.maxLines ?? DEFAULT_CI_LOG_TAIL_MAX_LINES,
        },
      ).text;

      return tail || null;
    } catch (error) {
      logger.debug(
        `Could not read GitHub Actions job log ${data.jobId}: ${error}`,
      );
      return null;
    }
  }

  private static extractResponseText(
    response: HTTPResponse<JSONObject>,
  ): string | null {
    if (typeof response.data === "string") {
      return response.data;
    }

    if (
      response.isText &&
      response.data &&
      typeof response.data === "object" &&
      typeof response.data["data"] === "string"
    ) {
      return response.data["data"];
    }

    return null;
  }

  /*
   * Lists failing completed jobs in a GitHub Actions workflow run and reads a
   * bounded, redacted log tail for each (capped at MAX_FAILING_ACTIONS_JOBS).
   */
  @CaptureSpan()
  public static async getWorkflowRunFailingJobLogsWithToken(data: {
    token: string;
    organizationName: string;
    repositoryName: string;
    workflowRunId: number;
    maxJobs?: number | undefined;
    maxChars?: number | undefined;
    maxLines?: number | undefined;
  }): Promise<Array<GitHubFailingJobLog>> {
    const maxJobs: number = Math.max(
      1,
      Math.min(10, data.maxJobs ?? MAX_FAILING_ACTIONS_JOBS),
    );

    try {
      const url: URL = URL.fromString(
        `https://api.github.com/repos/${encodeURIComponent(
          data.organizationName,
        )}/${encodeURIComponent(
          data.repositoryName,
        )}/actions/runs/${Math.floor(data.workflowRunId)}/jobs?per_page=50`,
      );

      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get({
          url,
          headers: GitHubUtil.buildApiHeaders(data.token),
          options: {
            timeout: ACTIONS_LOG_TIMEOUT_MS,
            abortAttemptOnTimeout: true,
            skipAuthRefresh: true,
          },
        });

      if (result instanceof HTTPErrorResponse) {
        return [];
      }

      const rawJobs: JSONArray = (result.data["jobs"] as JSONArray) || [];
      const failingJobs: Array<GitHubFailingJobLog> = [];

      for (const entry of rawJobs) {
        const job: JSONObject = entry as JSONObject;

        if (!job || typeof job !== "object") {
          continue;
        }

        const conclusion: string = String(
          job["conclusion"] || "",
        ).toLowerCase();

        if (
          job["status"] !== "completed" ||
          !REPAIRABLE_CHECK_RUN_CONCLUSIONS.includes(conclusion)
        ) {
          continue;
        }

        const jobId: number = Number(job["id"]);

        if (!Number.isSafeInteger(jobId) || jobId <= 0) {
          continue;
        }

        const rawSteps: JSONArray = Array.isArray(job["steps"])
          ? (job["steps"] as JSONArray)
          : [];
        const failedSteps: Array<string> = rawSteps
          .filter((stepEntry: JSONObject): boolean => {
            const step: JSONObject = stepEntry as JSONObject;
            const stepConclusion: string = String(
              step?.["conclusion"] || "",
            ).toLowerCase();
            return REPAIRABLE_CHECK_RUN_CONCLUSIONS.includes(stepConclusion);
          })
          .map((stepEntry: JSONObject): string => {
            return CiFailureLogSanitizer.redactText(
              String((stepEntry as JSONObject)?.["name"] || ""),
            ).trim();
          })
          .filter(Boolean)
          .slice(0, 10);

        const logTail: string | null =
          await GitHubUtil.getActionsJobLogTailWithToken({
            token: data.token,
            organizationName: data.organizationName,
            repositoryName: data.repositoryName,
            jobId,
            maxChars: data.maxChars ?? DEFAULT_CI_LOG_TAIL_MAX_CHARS,
            maxLines: data.maxLines ?? DEFAULT_CI_LOG_TAIL_MAX_LINES,
          });

        const htmlUrl: string | undefined =
          typeof job["html_url"] === "string" && job["html_url"].trim()
            ? job["html_url"].trim()
            : undefined;
        const name: string =
          (typeof job["name"] === "string" &&
            CiFailureLogSanitizer.redactText(job["name"]).trim()) ||
          `Job #${jobId}`;

        failingJobs.push({
          jobId,
          name,
          conclusion,
          ...(htmlUrl ? { htmlUrl } : {}),
          failedSteps,
          ...(logTail ? { logTail } : {}),
        });

        if (failingJobs.length >= maxJobs) {
          break;
        }
      }

      return failingJobs;
    } catch (error) {
      logger.debug(
        `Could not list failing jobs for GitHub workflow run ${data.workflowRunId}: ${error}`,
      );
      return [];
    }
  }

  /*
   * Formats failing check details and/or Actions job logs into one bounded,
   * redacted summary string for CI failure auto-repair.
   */
  public static formatFailingChecksReport(data: {
    failingChecks: ReadonlyArray<GitHubFailingCheckDetail>;
    failingJobs: ReadonlyArray<GitHubFailingJobLog>;
    maxChars?: number | undefined;
  }): GitHubFailingChecksReport {
    const sections: Array<CiFailureSection> = [];
    const nameSet: Set<string> = new Set();

    for (const job of data.failingJobs) {
      nameSet.add(job.name);
      const lines: Array<string> = [`Conclusion: ${job.conclusion}`];

      if (job.failedSteps.length > 0) {
        lines.push(`Failed step(s): ${job.failedSteps.join(", ")}`);
      }

      if (job.logTail) {
        lines.push("Log tail:", "```text", job.logTail, "```");
      }

      sections.push({
        title: `Job: ${job.name}`,
        body: lines.join("\n"),
      });
    }

    for (const check of data.failingChecks) {
      nameSet.add(check.name);
      const lines: Array<string> = [`Conclusion: ${check.conclusion}`];

      if (check.outputTitle) {
        lines.push(`Title: ${check.outputTitle}`);
      }

      if (check.outputSummary) {
        lines.push(`Summary:\n${check.outputSummary}`);
      }

      if (check.outputText) {
        lines.push(`Output:\n${check.outputText}`);
      }

      if (check.annotations.length > 0) {
        lines.push("Annotations:");

        for (const annotation of check.annotations) {
          const location: string = annotation.path
            ? `${annotation.path}:${annotation.startLine}`
            : "(no file)";
          const prefix: string = annotation.title
            ? `[${annotation.annotationLevel}] ${location} (${annotation.title})`
            : `[${annotation.annotationLevel}] ${location}`;
          lines.push(`- ${prefix}: ${annotation.message}`);
        }
      }

      if (check.logTail) {
        lines.push("Log tail:", "```text", check.logTail, "```");
      }

      sections.push({
        title: `Check: ${check.name}`,
        body: lines.join("\n"),
      });
    }

    const headSha: string | undefined = data.failingChecks.find(
      (check: GitHubFailingCheckDetail): boolean => {
        return Boolean(check.headSha);
      },
    )?.headSha;

    return {
      ...(headSha ? { headSha } : {}),
      failingCheckNames: Array.from(nameSet),
      failingChecks: [...data.failingChecks],
      failingJobs: [...data.failingJobs],
      summaryText: CiFailureLogSanitizer.formatFailureSummary(
        sections,
        data.maxChars ?? DEFAULT_CI_FAILURE_SUMMARY_MAX_CHARS,
      ),
    };
  }

  /*
   * Reads bounded, redacted failing-check annotations and (when the
   * installation grants `actions: read`) failing job log tails for a ref.
   *
   * Degrades gracefully on installations that only have `checks: read` (never
   * fails on 422 when requesting `actions: read`).
   */
  @CaptureSpan()
  public static async getFailingCheckDetails(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    headRefName: string;
    workflowRunId?: number | undefined;
    excludeAppSlug?: string | null | undefined;
    maxChecks?: number | undefined;
    maxChars?: number | undefined;
    maxLines?: number | undefined;
  }): Promise<GitHubFailingChecksReport> {
    let token: GitHubInstallationToken;
    let hasActionsRead: boolean = false;

    try {
      token = await GitHubUtil.getRepositoryAccessToken({
        installationId: data.installationId,
        organizationName: data.organizationName,
        repositoryName: data.repositoryName,
        permissions: {
          checks: "read",
          actions: "read",
          metadata: "read",
        },
      });
      hasActionsRead = true;
    } catch (error) {
      if (error instanceof GitHubInstallationNotFoundError) {
        throw error;
      }

      token = await GitHubUtil.getRepositoryAccessToken({
        installationId: data.installationId,
        organizationName: data.organizationName,
        repositoryName: data.repositoryName,
        permissions: {
          checks: "read",
          metadata: "read",
        },
      });
      hasActionsRead = false;
    }

    let failingJobs: Array<GitHubFailingJobLog> = [];

    if (hasActionsRead && data.workflowRunId) {
      failingJobs = await GitHubUtil.getWorkflowRunFailingJobLogsWithToken({
        token: token.token,
        organizationName: data.organizationName,
        repositoryName: data.repositoryName,
        workflowRunId: data.workflowRunId,
        maxChars: data.maxChars,
        maxLines: data.maxLines,
      });
    }

    let failingChecks: Array<GitHubFailingCheckDetail> = [];

    try {
      const checkRunsUrl: URL = URL.fromString(
        `https://api.github.com/repos/${encodeURIComponent(
          data.organizationName,
        )}/${encodeURIComponent(
          data.repositoryName,
        )}/commits/${encodeURIComponent(data.headRefName)}/check-runs?per_page=100`,
      );

      const checkRunsResponse: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get({
          url: checkRunsUrl,
          headers: GitHubUtil.buildApiHeaders(token.token),
          options: {
            timeout: ACTIONS_LOG_TIMEOUT_MS,
            abortAttemptOnTimeout: true,
            skipAuthRefresh: true,
          },
        });

      if (!(checkRunsResponse instanceof HTTPErrorResponse)) {
        const rawCheckRuns: JSONArray =
          (checkRunsResponse.data["check_runs"] as JSONArray) || [];
        failingChecks = GitHubUtil.extractFailingCheckRuns(rawCheckRuns, {
          maxChecks: data.maxChecks,
          excludeAppSlug: data.excludeAppSlug,
        });

        const coveredJobIds: Set<number> = new Set(
          failingJobs.map((job: GitHubFailingJobLog): number => {
            return job.jobId;
          }),
        );

        for (const check of failingChecks) {
          check.annotations = await GitHubUtil.getCheckRunAnnotationsWithToken({
            token: token.token,
            organizationName: data.organizationName,
            repositoryName: data.repositoryName,
            checkRunId: check.id,
          });

          if (hasActionsRead && !coveredJobIds.has(check.id)) {
            const logTail: string | null =
              await GitHubUtil.getActionsJobLogTailWithToken({
                token: token.token,
                organizationName: data.organizationName,
                repositoryName: data.repositoryName,
                jobId: check.id,
                maxChars: data.maxChars,
                maxLines: data.maxLines,
              });

            if (logTail) {
              check.logTail = logTail;
            }
          }
        }
      }
    } catch (error) {
      logger.debug(
        `Could not read failing check runs for ${data.organizationName}/${data.repositoryName}@${data.headRefName}: ${error}`,
      );
    }

    return GitHubUtil.formatFailingChecksReport({
      failingChecks,
      failingJobs,
      maxChars: data.maxChars ?? DEFAULT_CI_FAILURE_SUMMARY_MAX_CHARS,
    });
  }

  /*
   * Exchanges the short-lived OAuth `code` GitHub appends to the install
   * redirect for a user-to-server access token.
   *
   * This is the ONLY thing that ties a redirect back to the human who
   * actually performed the install: `installation_id` is just a number in a
   * query string that anyone can type, but `code` is minted by GitHub for one
   * specific GitHub user and is single-use. Pair it with
   * listInstallationIdsForUserAccessToken below to answer "does this person
   * really control this installation?".
   */
  @CaptureSpan()
  public static async exchangeOAuthCodeForUserAccessToken(
    code: string,
  ): Promise<string> {
    if (!GitHubAppClientId || !GitHubAppClientSecret) {
      throw new BadDataException(
        'GitHub App OAuth is not configured on this OneUptime instance. Set GITHUB_APP_CLIENT_ID and GITHUB_APP_CLIENT_SECRET, and enable "Request user authorization (OAuth) during installation" in the GitHub App settings.',
      );
    }

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.post(
      {
        url: URL.fromString("https://github.com/login/oauth/access_token"),
        data: {
          client_id: GitHubAppClientId,
          client_secret: GitHubAppClientSecret,
          code: code,
        },
        headers: {
          Accept: "application/json",
        },
      },
    );

    if (result instanceof HTTPErrorResponse) {
      throw new BadDataException(
        "Could not verify the GitHub App installation with GitHub. Please restart the installation from OneUptime.",
      );
    }

    const accessToken: string | undefined =
      result.data["access_token"]?.toString();

    /*
     * GitHub answers a bad / expired / already-redeemed code with HTTP 200 and
     * an `error` body, so a non-error status is not enough on its own.
     */
    if (!accessToken) {
      throw new BadDataException(
        "The GitHub authorization code is invalid or has already been used. Please restart the installation from OneUptime.",
      );
    }

    return accessToken;
  }

  /*
   * Every installation of THIS GitHub App that the user behind
   * `userAccessToken` can see, with the account each one is on. GitHub
   * scopes this endpoint to the app the token was issued for, so a token
   * minted by another app cannot widen it.
   *
   * Seeing an installation is not administering it: GitHub lists one for
   * anyone with access to a repository in it, an organization member with
   * read access included. userAdministersInstallation answers that.
   */
  @CaptureSpan()
  public static async listInstallationsForUserAccessToken(
    userAccessToken: string,
  ): Promise<Array<GitHubUserInstallation>> {
    const userInstallations: Array<GitHubUserInstallation> = [];
    let page: number = 1;
    let hasMore: boolean = true;

    while (hasMore) {
      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get({
          url: URL.fromString(
            `https://api.github.com/user/installations?per_page=100&page=${page}`,
          ),
          headers: GitHubUtil.buildApiHeaders(userAccessToken),
        });

      if (result instanceof HTTPErrorResponse) {
        throw new BadDataException(
          "Could not read your GitHub App installations from GitHub. Please restart the installation from OneUptime.",
        );
      }

      const installations: JSONArray =
        (result.data["installations"] as JSONArray) || [];

      for (const installation of installations) {
        const installationId: string | undefined = (
          installation as JSONObject
        )?.["id"]?.toString();

        if (!installationId) {
          continue;
        }

        const account: JSONObject =
          ((installation as JSONObject)["account"] as JSONObject) || {};

        userInstallations.push({
          installationId: installationId,
          accountLogin: account["login"]?.toString() || "",
          accountId:
            typeof account["id"] === "number"
              ? (account["id"] as number)
              : null,
          accountType: account["type"]?.toString() || "",
        });
      }

      hasMore = installations.length === 100;
      page++;
    }

    return userInstallations;
  }

  // The IDs of the installations listInstallationsForUserAccessToken returns.
  @CaptureSpan()
  public static async listInstallationIdsForUserAccessToken(
    userAccessToken: string,
  ): Promise<Array<string>> {
    return (
      await GitHubUtil.listInstallationsForUserAccessToken(userAccessToken)
    ).map((installation: GitHubUserInstallation) => {
      return installation.installationId;
    });
  }

  // The GitHub account behind a user access token.
  @CaptureSpan()
  public static async getUserForAccessToken(
    userAccessToken: string,
  ): Promise<{ id: number; login: string }> {
    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: URL.fromString("https://api.github.com/user"),
      headers: GitHubUtil.buildApiHeaders(userAccessToken),
    });

    if (
      result instanceof HTTPErrorResponse ||
      typeof result.data["id"] !== "number"
    ) {
      throw new BadDataException(
        "Could not read your GitHub account from GitHub. Please restart the installation from OneUptime.",
      );
    }

    return {
      id: result.data["id"] as number,
      login: result.data["login"]?.toString() || "",
    };
  }

  /*
   * Does the GitHub account behind `userAccessToken` administer
   * `installation`?
   *
   * Connecting an installation gives a OneUptime project write access,
   * through the app, to every repository in it. So only someone who holds
   * that access themselves may connect one:
   *
   *  - on a personal account, the account's owner;
   *  - on an organization, someone with admin on every repository the
   *    installation can access - as an owner of the organization has.
   *
   * Read access to one of its repositories, which is enough for GitHub to
   * list the installation to a person, is not enough to connect it.
   */
  @CaptureSpan()
  public static async userAdministersInstallation(data: {
    userAccessToken: string;
    userId: number;
    installation: GitHubUserInstallation;
  }): Promise<boolean> {
    if (data.installation.accountType === "User") {
      return data.installation.accountId === data.userId;
    }

    if (data.installation.accountType !== "Organization") {
      return false;
    }

    const installationRepositoryCount: number =
      await GitHubUtil.countRepositoriesForInstallation(
        data.installation.installationId,
      );

    if (installationRepositoryCount === 0) {
      return false;
    }

    let administeredRepositoryCount: number = 0;
    let page: number = 1;
    let hasMore: boolean = true;

    while (hasMore) {
      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get({
          url: URL.fromString(
            `https://api.github.com/user/installations/${encodeURIComponent(
              data.installation.installationId,
            )}/repositories?per_page=100&page=${page}`,
          ),
          headers: GitHubUtil.buildApiHeaders(data.userAccessToken),
        });

      if (result instanceof HTTPErrorResponse) {
        throw new BadDataException(
          "Could not read your access to the installation's repositories from GitHub. Please restart the installation from OneUptime.",
        );
      }

      const repositories: JSONArray =
        (result.data["repositories"] as JSONArray) || [];

      for (const repository of repositories) {
        const permissions: JSONObject | undefined = (repository as JSONObject)[
          "permissions"
        ] as JSONObject | undefined;

        if (permissions?.["admin"] !== true) {
          return false;
        }

        administeredRepositoryCount++;
      }

      hasMore =
        repositories.length === 100 &&
        administeredRepositoryCount < installationRepositoryCount;
      page++;
    }

    /*
     * GitHub lists only the repositories the person can see, so a shorter
     * list means repositories in the installation they cannot even read.
     */
    return administeredRepositoryCount === installationRepositoryCount;
  }

  // How many repositories an installation can access, as the app sees it.
  private static async countRepositoriesForInstallation(
    installationId: string,
  ): Promise<number> {
    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(installationId, {
        permissions: {
          metadata: "read",
        },
      });

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: URL.fromString(
        "https://api.github.com/installation/repositories?per_page=1",
      ),
      headers: GitHubUtil.buildApiHeaders(tokenData.token),
    });

    if (
      result instanceof HTTPErrorResponse ||
      typeof result.data["total_count"] !== "number"
    ) {
      throw new BadDataException(
        "Could not read the installation's repositories from GitHub. Please restart the installation from OneUptime.",
      );
    }

    return result.data["total_count"] as number;
  }

  /*
   * Trades the OAuth `code` of a sign-in for the installations of this app
   * its GitHub account administers - what that person may connect to a
   * project when the app is already installed.
   */
  @CaptureSpan()
  public static async listInstallationsUserAdministers(
    oauthCode: string,
  ): Promise<Array<GitHubUserInstallation>> {
    const userAccessToken: string =
      await GitHubUtil.exchangeOAuthCodeForUserAccessToken(oauthCode);

    const user: { id: number; login: string } =
      await GitHubUtil.getUserForAccessToken(userAccessToken);

    const administered: Array<GitHubUserInstallation> = [];

    for (const installation of await GitHubUtil.listInstallationsForUserAccessToken(
      userAccessToken,
    )) {
      if (
        await GitHubUtil.userAdministersInstallation({
          userAccessToken: userAccessToken,
          userId: user.id,
          installation: installation,
        })
      ) {
        administered.push(installation);
      }
    }

    return administered;
  }

  /*
   * Proves that the person completing the install redirect administers the
   * installation they claim, by round-tripping the OAuth code through GitHub.
   * Throws (never returns false) so no caller can accidentally treat a
   * verification failure as a pass.
   */
  @CaptureSpan()
  public static async assertUserControlsInstallation(data: {
    oauthCode: string;
    installationId: string;
  }): Promise<void> {
    const userAccessToken: string =
      await GitHubUtil.exchangeOAuthCodeForUserAccessToken(data.oauthCode);

    const installation: GitHubUserInstallation | undefined = (
      await GitHubUtil.listInstallationsForUserAccessToken(userAccessToken)
    ).find((candidate: GitHubUserInstallation) => {
      return candidate.installationId === data.installationId.toString();
    });

    if (!installation) {
      throw new BadDataException(
        "The GitHub account you authorized does not have access to this GitHub App installation. Please restart the installation from OneUptime.",
      );
    }

    const user: { id: number; login: string } =
      await GitHubUtil.getUserForAccessToken(userAccessToken);

    if (
      !(await GitHubUtil.userAdministersInstallation({
        userAccessToken: userAccessToken,
        userId: user.id,
        installation: installation,
      }))
    ) {
      throw new BadDataException(
        "The GitHub account you authorized does not administer this GitHub App installation. Please install the app with an account that does.",
      );
    }
  }

  /**
   * Lists repositories accessible to a GitHub App installation
   * @param installationId - The GitHub App installation ID
   * @returns Array of repositories
   */
  @CaptureSpan()
  public static async listRepositoriesForInstallation(
    installationId: string,
  ): Promise<Array<GitHubRepository>> {
    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(installationId);

    const allRepositories: Array<GitHubRepository> = [];
    let page: number = 1;
    let hasMore: boolean = true;

    while (hasMore) {
      const url: URL = URL.fromString(
        `https://api.github.com/installation/repositories?per_page=100&page=${page}`,
      );

      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get({
          url: url,
          data: {},
          headers: {
            Authorization: `Bearer ${tokenData.token}`,
            Accept: "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
          },
        });

      if (result instanceof HTTPErrorResponse) {
        throw result;
      }

      const repositories: JSONArray =
        (result.data["repositories"] as JSONArray) || [];

      for (const repo of repositories) {
        const repoData: JSONObject = repo as JSONObject;
        const owner: JSONObject = repoData["owner"] as JSONObject;

        allRepositories.push({
          id: repoData["id"] as number,
          name: repoData["name"] as string,
          fullName: repoData["full_name"] as string,
          private: repoData["private"] as boolean,
          htmlUrl: repoData["html_url"] as string,
          description: (repoData["description"] as string) || null,
          defaultBranch: repoData["default_branch"] as string,
          ownerLogin: owner["login"] as string,
        });
      }

      // Check if there are more pages
      if (repositories.length < 100) {
        hasMore = false;
      } else {
        page++;
      }
    }

    return allRepositories;
  }

  /**
   * Lists every file (blob) path in a repository's tree at the given branch.
   * Results are cached in GlobalCache for an hour because callers (e.g. the
   * stack-trace repository resolver) may probe several repositories per
   * exception and re-run often.
   * @returns Array of repository-relative file paths
   */
  /*
   * Whether a GitHub lookup error on a pinned commitSha means the commit ref
   * is missing/unavailable (404/422/409/400) so falling back to branchName is
   * safe — never swallowing auth, installation-not-found, or rate-limit errors.
   */
  public static isCommitRefFallbackError(error: unknown): boolean {
    if (error instanceof GitHubInstallationNotFoundError) {
      return false;
    }

    if (error instanceof HTTPErrorResponse) {
      return (
        error.statusCode === 404 ||
        error.statusCode === 422 ||
        error.statusCode === 409 ||
        error.statusCode === 400
      );
    }

    return false;
  }

  private static async fetchRepositoryTreePathsAtRef(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    ref: string;
  }): Promise<Array<string>> {
    const cacheNamespace: string = "github-repo-tree";

    /*
     * The installation is part of the key because this cache is read BEFORE a
     * token is minted — so the key is doing the access control for a cache
     * hit. Keyed on org/repo/branch alone, any caller who could name someone
     * else's repository would be served that repository's cached private file
     * listing without ever proving access to it.
     */
    const cacheKey: string = `${data.installationId}:${data.organizationName}/${data.repositoryName}@${data.ref}`;

    try {
      const cachedPaths: Array<string> | null =
        await GlobalCache.getStringArray(cacheNamespace, cacheKey);

      if (cachedPaths !== null) {
        return cachedPaths;
      }
    } catch (err) {
      // Cache being unavailable must not block the tree fetch.
      logger.debug(err);
    }

    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: {
          contents: "read",
          metadata: "read",
        },
      });

    const url: URL = URL.fromString(
      `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/git/trees/${data.ref}?recursive=1`,
    );

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: url,
      headers: {
        Authorization: `Bearer ${tokenData.token}`,
        Accept: "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
      },
    });

    if (result instanceof HTTPErrorResponse) {
      throw result;
    }

    if (result.data["truncated"] === true) {
      logger.warn(
        `GitHub tree for ${data.organizationName}/${data.repositoryName}@${data.ref} is truncated - the repository is very large, so path matching may be incomplete.`,
      );
    }

    const tree: JSONArray = (result.data["tree"] as JSONArray) || [];
    const paths: Array<string> = [];

    for (const entry of tree) {
      const entryData: JSONObject = entry as JSONObject;

      if (entryData["type"] === "blob" && entryData["path"]) {
        paths.push(entryData["path"] as string);
      }
    }

    try {
      await GlobalCache.setStringArray(cacheNamespace, cacheKey, paths, {
        expiresInSeconds: 60 * 60, // 1 hour
      });
    } catch (err) {
      logger.debug(err);
    }

    return paths;
  }

  /*
   * Reads a repository's file tree at a deployed commitSha when provided and
   * valid, automatically falling back to branchName if the commit is missing
   * (404/422/409/400) or invalid, and recording which ref actually answered.
   */
  @CaptureSpan()
  public static async getRepositoryTreePathsWithRef(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    branchName: string;
    commitSha?: string | undefined;
    fallbackToBranch?: boolean | undefined;
  }): Promise<GitHubRepositoryTreePathsResult> {
    const validatedSha: string | null = CodeHostText.normalizeCommitSha(
      data.commitSha,
    );
    const shouldFallback: boolean = data.fallbackToBranch !== false;

    if (validatedSha) {
      try {
        const paths: Array<string> =
          await GitHubUtil.fetchRepositoryTreePathsAtRef({
            installationId: data.installationId,
            organizationName: data.organizationName,
            repositoryName: data.repositoryName,
            ref: validatedSha,
          });

        return {
          paths,
          ref: validatedSha,
          isCommitPinned: true,
        };
      } catch (err) {
        if (!shouldFallback || !GitHubUtil.isCommitRefFallbackError(err)) {
          throw err;
        }

        logger.debug(
          `GitHub tree lookup for ${data.organizationName}/${data.repositoryName}@${validatedSha} failed; falling back to ${data.branchName}: ${err}`,
        );
      }
    }

    const paths: Array<string> = await GitHubUtil.fetchRepositoryTreePathsAtRef(
      {
        installationId: data.installationId,
        organizationName: data.organizationName,
        repositoryName: data.repositoryName,
        ref: data.branchName,
      },
    );

    return {
      paths,
      ref: data.branchName,
      isCommitPinned: false,
    };
  }

  @CaptureSpan()
  public static async getRepositoryTreePaths(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    branchName: string;
    commitSha?: string | undefined;
    fallbackToBranch?: boolean | undefined;
  }): Promise<Array<string>> {
    const result: GitHubRepositoryTreePathsResult =
      await GitHubUtil.getRepositoryTreePathsWithRef(data);

    return result.paths;
  }

  private static async fetchFileContentAtRef(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    ref: string;
    filePath: string;
  }): Promise<GitHubFileContent | null> {
    /*
     * Each path segment is encoded separately: encodeURIComponent would turn
     * the directory separators into %2F, which the Contents API treats as part
     * of a (nonexistent) filename rather than as a path.
     */
    const encodedPath: string = data.filePath
      .split("/")
      .map((segment: string) => {
        return encodeURIComponent(segment);
      })
      .join("/");

    const url: URL = URL.fromString(
      `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/contents/${encodedPath}?ref=${encodeURIComponent(data.ref)}`,
    );

    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: {
          contents: "read",
          metadata: "read",
        },
      });

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: url,
      headers: {
        Authorization: `Bearer ${tokenData.token}`,
        Accept: "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
      },
    });

    if (result instanceof HTTPErrorResponse) {
      if (result.statusCode === 404) {
        return null;
      }
      throw result;
    }

    /*
     * A directory returns a JSON array, not an object. Treat it as "not a
     * readable file" rather than erroring — the model routinely guesses a
     * directory path, and a null lets it self-correct via search_code.
     */
    if (Array.isArray(result.data)) {
      return null;
    }

    if (result.data["type"] !== "file") {
      return null;
    }

    const sizeInBytes: number = (result.data["size"] as number) || 0;
    const encodedContent: string = (result.data["content"] as string) || "";

    /*
     * `encoding` — not an empty `content` — is what distinguishes an oversized
     * blob from an empty one. Over ~1MB the API declines to inline the blob and
     * returns encoding "none" with content ""; a legitimately empty 0-byte file
     * returns encoding "base64" with content "" too. Keying off the empty
     * string alone would report every empty file as too large.
     */
    const encoding: string = (result.data["encoding"] as string) || "";

    if (encoding === "none") {
      throw new BadDataException(
        `${data.filePath} is ${sizeInBytes} bytes, which is too large for GitHub to return inline (the limit is 1MB). Read a specific region of it is not possible via this tool.`,
      );
    }

    if (encoding && encoding !== "base64") {
      throw new BadDataException(
        `${data.filePath} came back in an unsupported encoding ("${encoding}").`,
      );
    }

    const content: string = encodedContent
      ? Buffer.from(encodedContent.replace(/\n/g, ""), "base64").toString(
          "utf8",
        )
      : "";

    /*
     * Binary files decode into mojibake that wastes context and can never
     * answer a question. A NUL byte is the cheapest reliable discriminator.
     */
    if (content.includes("\0")) {
      return null;
    }

    const blobSha: string = (result.data["sha"] as string) || "";

    return {
      content: content,
      filePath: data.filePath,
      sizeInBytes: sizeInBytes,
      totalLines: GitHubUtil.countLines(content),
      htmlUrl: (result.data["html_url"] as string) || "",
      ...(blobSha ? { blobSha: blobSha } : {}),
    };
  }

  /**
   * Reads one file's contents from a repository over the Contents API, with no
   * clone. This is what makes reading code viable from a request-scoped caller
   * (e.g. the chat toolbox, which has a 45s per-tool timeout a clone cannot
   * fit).
   *
   * Returns null when the path does not exist on the branch, so callers can
   * tell "no such file" apart from a transport failure without catching.
   * When `commitSha` is supplied, reads at that commit first and falls back to
   * `branchName` if the commit/path is not found (recording `ref` and
   * `isCommitPinned` on the returned content).
   * @returns The file's text plus its total line count, or null if not found
   */
  @CaptureSpan()
  public static async getFileContent(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    branchName: string;
    filePath: string;
    commitSha?: string | undefined;
    fallbackToBranch?: boolean | undefined;
  }): Promise<GitHubFileContent | null> {
    const hasCommitRequest: boolean = data.commitSha !== undefined;

    if (!hasCommitRequest) {
      return await GitHubUtil.fetchFileContentAtRef({
        installationId: data.installationId,
        organizationName: data.organizationName,
        repositoryName: data.repositoryName,
        ref: data.branchName,
        filePath: data.filePath,
      });
    }

    const validatedSha: string | null = CodeHostText.normalizeCommitSha(
      data.commitSha,
    );
    const shouldFallback: boolean = data.fallbackToBranch !== false;

    if (validatedSha) {
      try {
        const pinned: GitHubFileContent | null =
          await GitHubUtil.fetchFileContentAtRef({
            installationId: data.installationId,
            organizationName: data.organizationName,
            repositoryName: data.repositoryName,
            ref: validatedSha,
            filePath: data.filePath,
          });

        if (pinned) {
          return {
            ...pinned,
            ref: validatedSha,
            isCommitPinned: true,
          };
        }

        if (!shouldFallback) {
          return null;
        }
      } catch (err) {
        if (!shouldFallback || !GitHubUtil.isCommitRefFallbackError(err)) {
          throw err;
        }

        logger.debug(
          `GitHub file lookup for ${data.organizationName}/${data.repositoryName}:${data.filePath}@${validatedSha} failed; falling back to ${data.branchName}: ${err}`,
        );
      }
    } else if (!shouldFallback) {
      return null;
    }

    const fallbackFile: GitHubFileContent | null =
      await GitHubUtil.fetchFileContentAtRef({
        installationId: data.installationId,
        organizationName: data.organizationName,
        repositoryName: data.repositoryName,
        ref: data.branchName,
        filePath: data.filePath,
      });

    if (!fallbackFile) {
      return null;
    }

    return {
      ...fallbackFile,
      ref: data.branchName,
      isCommitPinned: false,
    };
  }

  /*
   * The git blob SHA of the file at each path on a branch (or pinned commitSha),
   * as a commit made there now would find it (issue #6313): null where there is
   * no file, or why it could not be read - a folder there, or GitHub's own
   * answer. One token for every path, read a few at a time over the Contents
   * API, which answers a file's SHA at any size it serves.
   */
  @CaptureSpan()
  public static async getFileBlobShas(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    branchName: string;
    filePaths: Array<string>;
    commitSha?: string | undefined;
  }): Promise<Array<GitHubFileBlob>> {
    if (data.filePaths.length === 0) {
      return [];
    }

    const ref: string =
      CodeHostText.normalizeCommitSha(data.commitSha) || data.branchName;

    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: { contents: "read", metadata: "read" },
      });

    return await ArrayUtil.mapWithConcurrency(
      data.filePaths,
      FILE_BLOB_READS_AT_ONCE,
      async (filePath: string): Promise<GitHubFileBlob> => {
        const encodedPath: string = filePath
          .split("/")
          .map((segment: string) => {
            return encodeURIComponent(segment);
          })
          .join("/");

        try {
          const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
            await API.get({
              url: URL.fromString(
                `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/contents/${encodedPath}?ref=${encodeURIComponent(ref)}`,
              ),
              headers: GitHubUtil.buildApiHeaders(tokenData.token),
            });

          if (result instanceof HTTPErrorResponse) {
            return result.statusCode === 404
              ? { filePath, blobSha: null }
              : {
                  filePath,
                  failure: `GitHub answered ${result.statusCode} for it.`,
                };
          }

          // A folder is a list of its entries: no file to write over.
          if (Array.isArray(result.data)) {
            return { filePath, failure: "It is a folder on GitHub." };
          }

          const sha: unknown = result.data["sha"];

          return typeof sha === "string" && sha
            ? { filePath, blobSha: sha }
            : { filePath, failure: "GitHub did not say which version it is." };
        } catch (error) {
          logger.debug(error);

          return { filePath, failure: "GitHub could not be reached." };
        }
      },
    );
  }

  /*
   * Line count that does not invent a phantom blank line for the trailing
   * newline virtually every source file ends with (a plain split("\n") counts
   * the empty string after it).
   */
  private static countLines(content: string): number {
    if (content === "") {
      return 0;
    }

    const lines: number = content.split("\n").length;

    return content.endsWith("\n") ? lines - 1 : lines;
  }

  /*
   * The repository's real default branch, read from GitHub rather than from
   * our stored mainBranchName. Callers refusing to write to the default branch
   * must ask GitHub: our column is a copy made at import time and drifts when
   * the repository is renamed or its default is changed.
   */
  @CaptureSpan()
  public static async getDefaultBranchName(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
  }): Promise<string> {
    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: { metadata: "read" },
      });

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: URL.fromString(
        `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}`,
      ),
      headers: GitHubUtil.buildApiHeaders(tokenData.token),
    });

    if (result instanceof HTTPErrorResponse) {
      throw result;
    }

    return (result.data["default_branch"] as string) || "";
  }

  /*
   * A repository's branch names, for a person picking the branch a task
   * starts from: the first page GitHub lists (at most `limit`, in GitHub's
   * order), or - given what the person typed - the branches whose names
   * start with it (the matching-refs API, which reads refs by prefix).
   * `isComplete` says the names are every branch that matches: false when
   * the page was full, so the picker searches instead of filtering.
   */
  @CaptureSpan()
  public static async listBranchNames(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    search?: string | undefined;
    limit: number;
  }): Promise<{ names: Array<string>; isComplete: boolean }> {
    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: { contents: "read", metadata: "read" },
      });

    const repositoryUrl: string = `https://api.github.com/repos/${encodeURIComponent(
      data.organizationName,
    )}/${encodeURIComponent(data.repositoryName)}`;

    const search: string = (data.search || "").trim();
    const limit: number = Math.max(1, Math.min(100, Math.floor(data.limit)));

    if (!search) {
      const result: HTTPErrorResponse | HTTPResponse<JSONArray> =
        await API.get<JSONArray>({
          url: URL.fromString(`${repositoryUrl}/branches?per_page=${limit}`),
          headers: GitHubUtil.buildApiHeaders(tokenData.token),
        });

      if (result instanceof HTTPErrorResponse) {
        throw result;
      }

      const names: Array<string> = GitHubUtil.readNames(
        Array.isArray(result.data) ? result.data : [],
        (entry: JSONObject): unknown => {
          return entry["name"];
        },
      );

      return { names, isComplete: names.length < limit };
    }

    /*
     * Each part of the prefix is encoded on its own: a branch name's "/"
     * is part of the ref's path, which matching-refs reads as written.
     */
    const prefix: string = search
      .split("/")
      .map((part: string): string => {
        return encodeURIComponent(part);
      })
      .join("/");

    const result: HTTPErrorResponse | HTTPResponse<JSONArray> =
      await API.get<JSONArray>({
        url: URL.fromString(
          `${repositoryUrl}/git/matching-refs/heads/${prefix}`,
        ),
        headers: GitHubUtil.buildApiHeaders(tokenData.token),
      });

    if (result instanceof HTTPErrorResponse) {
      // A prefix nothing starts with reads as an empty list on GitHub; a 404 too.
      if (result.statusCode === 404) {
        return { names: [], isComplete: true };
      }

      throw result;
    }

    const names: Array<string> = GitHubUtil.readNames(
      Array.isArray(result.data) ? result.data : [],
      (entry: JSONObject): unknown => {
        const ref: unknown = entry["ref"];

        return typeof ref === "string" && ref.startsWith(BRANCH_REF_PREFIX)
          ? ref.substring(BRANCH_REF_PREFIX.length)
          : null;
      },
    );

    return {
      names: names.slice(0, limit),
      isComplete: names.length <= limit,
    };
  }

  // The names a GitHub list holds, once each and in its order.
  private static readNames(
    entries: JSONArray,
    readName: (entry: JSONObject) => unknown,
  ): Array<string> {
    const names: Array<string> = [];
    const seen: Set<string> = new Set<string>();

    for (const entry of entries) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        continue;
      }

      const name: unknown = readName(entry as JSONObject);

      if (typeof name === "string" && name.length > 0 && !seen.has(name)) {
        seen.add(name);
        names.push(name);
      }
    }

    return names;
  }

  /*
   * One branch's head sha and protection flag, or null when the branch does
   * not exist. Protection is part of the same payload, so a caller enforcing
   * "never write to a protected branch" needs no second round-trip.
   */
  @CaptureSpan()
  public static async getBranch(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    branchName: string;
  }): Promise<GitHubBranchInfo | null> {
    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: { contents: "read", metadata: "read" },
      });

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: URL.fromString(
        `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/branches/${encodeURIComponent(data.branchName)}`,
      ),
      headers: GitHubUtil.buildApiHeaders(tokenData.token),
    });

    if (result instanceof HTTPErrorResponse) {
      if (result.statusCode === 404) {
        return null;
      }
      throw result;
    }

    const commit: JSONObject = (result.data["commit"] as JSONObject) || {};

    return {
      name: (result.data["name"] as string) || data.branchName,
      headSha: (commit["sha"] as string) || "",
      isProtected: result.data["protected"] === true,
    };
  }

  /*
   * Commit a set of whole-file changes onto an EXISTING branch, with no clone,
   * via the Git Data API (blobs → tree → commit → move ref).
   *
   * The tree is built on the branch head's tree, so files not named here are
   * untouched, and all changes land as ONE commit — a partial write cannot be
   * left behind if a later step fails.
   *
   * This deliberately does NOT decide what may be written to: enforcing the
   * default/protected-branch refusal is the caller's job, because only the
   * caller knows the trust context of the change.
   *
   * Held to the files as they were read (expected, issue #6331): the head's
   * tree, which step 3 reads anyway, must still have each of them as read -
   * a push that landed since is refused before anything is written, never
   * built on and written over (CodeHostFilesMovedError). And the branch only
   * moves as a fast-forward, so a push while the commit is made refuses it
   * too; one to other files only is no reason to - the commit is built once
   * more on the branch's new head, its files held again.
   */
  @CaptureSpan()
  public static async commitFilesToBranch(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    branchName: string;
    changes: Array<GitHubFileChange>;
    commitMessage: string;
    expected?: ReadonlyArray<CodeHostFileExpected> | undefined;
  }): Promise<GitHubCommitResult> {
    if (data.changes.length === 0) {
      throw new BadDataException("No file changes were provided to commit.");
    }

    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: { contents: "write", metadata: "read" },
      });

    const headers: Headers = GitHubUtil.buildApiHeaders(tokenData.token);
    const repoApiUrl: string = `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}`;

    // A blob per changed file, made once, whichever head the commit is built on.
    const blobShas: Map<string, string> = new Map<string, string>();

    for (let attempt: number = 1; ; attempt++) {
      const made: GitHubCommitResult | "moved" =
        await GitHubUtil.commitOnBranchHead({
          ...data,
          headers,
          repoApiUrl,
          blobShas,
        });

      if (made !== "moved") {
        return made;
      }

      // Moved while it was made: once more on its new head, held again - then refused.
      if (!data.expected || attempt >= 2) {
        throw new CodeHostFilesMovedError({
          filePaths: data.changes.map((change: GitHubFileChange): string => {
            return change.filePath;
          }),
          reason:
            "GitHub did not move the branch: it changed while the commit was being made.",
        });
      }
    }
  }

  /*
   * One commit built on the branch's head as it is now, and the branch moved
   * to it as a fast-forward (commitFilesToBranch): the commit, or "moved"
   * when the branch moved meanwhile and GitHub refused to move it.
   */
  private static async commitOnBranchHead(data: {
    branchName: string;
    changes: Array<GitHubFileChange>;
    commitMessage: string;
    expected?: ReadonlyArray<CodeHostFileExpected> | undefined;
    organizationName: string;
    repositoryName: string;
    headers: Headers;
    repoApiUrl: string;
    blobShas: Map<string, string>;
  }): Promise<GitHubCommitResult | "moved"> {
    const headers: Headers = data.headers;
    const repoApiUrl: string = data.repoApiUrl;

    // 1. Where the branch currently points.
    const refResult: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.get({
        url: URL.fromString(
          `${repoApiUrl}/git/ref/heads/${encodeURIComponent(data.branchName)}`,
        ),
        headers: headers,
      });

    if (refResult instanceof HTTPErrorResponse) {
      throw refResult;
    }

    const baseCommitSha: string = ((refResult.data["object"] as JSONObject) ||
      {})["sha"] as string;

    // 2. That commit's tree, so unnamed files carry over untouched.
    const baseCommitResult: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.get({
        url: URL.fromString(`${repoApiUrl}/git/commits/${baseCommitSha}`),
        headers: headers,
      });

    if (baseCommitResult instanceof HTTPErrorResponse) {
      throw baseCommitResult;
    }

    const baseTreeSha: string = ((baseCommitResult.data[
      "tree"
    ] as JSONObject) || {})["sha"] as string;

    /*
     * 3. The existing mode of every path we are about to rewrite.
     *
     * A tree entry is (mode, type, path, sha) and an entry we supply REPLACES
     * the base_tree's entry wholesale — there is no "keep the existing mode"
     * option. Hardcoding 100644 would therefore silently demote executables
     * (100755 -> not executable) and turn symlinks (120000) into regular files
     * holding the link text. Both render as a one-line mode header in a diff
     * that reviewers skim past, so it must be right here rather than caught in
     * review.
     */
    const baseTree: GitHubTreeEntries = await GitHubUtil.getTreeEntries({
      repoApiUrl,
      headers,
      treeSha: baseTreeSha,
    });
    const existingModes: Map<string, string> = new Map<string, string>();

    for (const [path, entry] of baseTree.entries.entries()) {
      existingModes.set(path, entry.mode);
    }

    /*
     * Each file it is held to, as this head has it (issue #6331): a file
     * that is not as it was read changed after the read - refused here,
     * before anything is written. A path a tree too large for GitHub to
     * list whole leaves out cannot be held: it is written as GitHub has it,
     * as it always was, and the fast-forward below still refuses a push
     * that lands while the commit is made.
     */
    const moved: Array<string> = [];

    for (const expected of data.expected || []) {
      const isWritten: boolean = data.changes.some(
        (change: GitHubFileChange): boolean => {
          return change.filePath === expected.filePath;
        },
      );
      const entry: GitHubTreeEntry | undefined = baseTree.entries.get(
        expected.filePath,
      );

      if (!isWritten || (!entry && baseTree.isTruncated)) {
        continue;
      }

      const blobThere: string | null =
        entry && entry.type === "blob" ? entry.sha : null;

      if (blobThere !== expected.blobSha) {
        moved.push(expected.filePath);
      }
    }

    if (moved.length > 0) {
      throw new CodeHostFilesMovedError({
        filePaths: moved,
        reason:
          "GitHub has a file the commit writes otherwise than it was read.",
      });
    }

    // 4. A blob per changed file, carrying the path's existing mode forward.
    const treeEntries: JSONArray = [];

    for (const change of data.changes) {
      let blobSha: string | undefined = data.blobShas.get(change.filePath);

      if (!blobSha) {
        const blobResult: HTTPErrorResponse | HTTPResponse<JSONObject> =
          await API.post({
            url: URL.fromString(`${repoApiUrl}/git/blobs`),
            data: {
              content: Buffer.from(change.content, "utf8").toString("base64"),
              encoding: "base64",
            },
            headers: headers,
          });

        if (blobResult instanceof HTTPErrorResponse) {
          throw blobResult;
        }

        blobSha = blobResult.data["sha"] as string;
        data.blobShas.set(change.filePath, blobSha);
      }

      const existingMode: string | undefined = existingModes.get(
        change.filePath,
      );

      /*
       * A symlink or submodule is not something a whole-file text write can
       * safely replace: writing a blob at a 120000 path would silently turn the
       * link into a file. Refuse rather than corrupt the tree.
       */
      if (existingMode === "120000" || existingMode === "160000") {
        throw new BadDataException(
          `"${change.filePath}" is a ${existingMode === "120000" ? "symlink" : "submodule"}, which cannot be rewritten as a text file.`,
        );
      }

      treeEntries.push({
        path: change.filePath,
        // New files default to a regular non-executable file.
        mode: existingMode || "100644",
        type: "blob",
        sha: blobSha,
      });
    }

    // 5. A tree layering those blobs over the base tree.
    const treeResult: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.post({
        url: URL.fromString(`${repoApiUrl}/git/trees`),
        data: {
          base_tree: baseTreeSha,
          tree: treeEntries,
        },
        headers: headers,
      });

    if (treeResult instanceof HTTPErrorResponse) {
      throw treeResult;
    }

    // 6. The commit itself.
    const commitResult: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.post({
        url: URL.fromString(`${repoApiUrl}/git/commits`),
        data: {
          message: data.commitMessage,
          tree: treeResult.data["sha"] as string,
          parents: [baseCommitSha],
        },
        headers: headers,
      });

    if (commitResult instanceof HTTPErrorResponse) {
      throw commitResult;
    }

    const newCommitSha: string = commitResult.data["sha"] as string;

    /*
     * 7. Move the branch. Not forced: a fast-forward-only update means a
     * concurrent push to this branch makes us fail loudly rather than silently
     * discarding someone else's commit.
     */
    const updateResult: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.patch({
        url: URL.fromString(
          `${repoApiUrl}/git/refs/heads/${encodeURIComponent(data.branchName)}`,
        ),
        data: {
          sha: newCommitSha,
          force: false,
        },
        headers: headers,
      });

    if (updateResult instanceof HTTPErrorResponse) {
      // The branch moved while the commit was made: GitHub kept the push.
      if (
        updateResult.statusCode === 422 &&
        updateResult.message.toLowerCase().includes("fast forward")
      ) {
        return "moved";
      }

      throw updateResult;
    }

    return {
      commitSha: newCommitSha,
      branchName: data.branchName,
      htmlUrl: `https://github.com/${data.organizationName}/${data.repositoryName}/commit/${newCommitSha}`,
    };
  }

  /*
   * Create a branch pointing at another branch's head. Returns false when the
   * branch already exists (GitHub answers 422), so callers can pick a fresh
   * name rather than treating it as a hard failure.
   */
  @CaptureSpan()
  public static async createBranch(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    newBranchName: string;
    fromBranchName: string;
  }): Promise<boolean> {
    const source: GitHubBranchInfo | null = await GitHubUtil.getBranch({
      installationId: data.installationId,
      organizationName: data.organizationName,
      repositoryName: data.repositoryName,
      branchName: data.fromBranchName,
    });

    if (!source) {
      throw new BadDataException(
        `Cannot branch from "${data.fromBranchName}" — no such branch in ${data.organizationName}/${data.repositoryName}.`,
      );
    }

    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: { contents: "write", metadata: "read" },
      });

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.post(
      {
        url: URL.fromString(
          `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/git/refs`,
        ),
        data: {
          ref: `refs/heads/${data.newBranchName}`,
          sha: source.headSha,
        },
        headers: GitHubUtil.buildApiHeaders(tokenData.token),
      },
    );

    if (result instanceof HTTPErrorResponse) {
      if (result.statusCode === 422) {
        return false;
      }
      throw result;
    }

    return true;
  }

  /*
   * Open a pull request using an installation token — the App-authenticated
   * sibling of the instance-method createPullRequest, which authenticates from
   * a clone's own token.
   *
   * Opened READY FOR REVIEW by default: a draft never reaches reviewers,
   * CODEOWNERS or review automation, which buried the work instead of
   * surfacing it. Human review is still mandatory — the safety boundary is
   * that we only ever write to a fresh branch and never merge anything.
   *
   * Pass isDraft: true to open a draft instead; GitHub answers 422 for
   * repositories whose plan lacks drafts, and we then retry ready-for-review
   * rather than losing the work.
   */
  @CaptureSpan()
  public static async createPullRequestWithToken(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    baseBranchName: string;
    headBranchName: string;
    title: string;
    body: string;
    isDraft?: boolean | undefined;
  }): Promise<PullRequest> {
    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getInstallationAccessToken(data.installationId, {
        permissions: { pull_requests: "write", contents: "write" },
      });

    const headers: Headers = GitHubUtil.buildApiHeaders(tokenData.token);
    const url: URL = URL.fromString(
      `https://api.github.com/repos/${data.organizationName}/${data.repositoryName}/pulls`,
    );

    const wantsDraft: boolean = data.isDraft === true;

    let result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.post({
      url: url,
      data: {
        base: data.baseBranchName,
        head: data.headBranchName,
        title: data.title,
        body: data.body,
        draft: wantsDraft,
      },
      headers: headers,
    });

    /*
     * Only retry when GitHub refused the DRAFT state specifically. A 422 is
     * also how it reports "a pull request already exists for this branch" and
     * an invalid head — retrying those just fails a second time and hides the
     * real message behind a misleading one.
     */
    if (
      result instanceof HTTPErrorResponse &&
      wantsDraft &&
      GitHubUtil.isDraftNotSupportedError(result)
    ) {
      logger.debug(
        `GitHub rejected the draft pull request for ${data.organizationName}/${data.repositoryName}; retrying as ready-for-review.`,
      );

      result = await API.post({
        url: url,
        data: {
          base: data.baseBranchName,
          head: data.headBranchName,
          title: data.title,
          body: data.body,
          draft: false,
        },
        headers: headers,
      });
    }

    if (result instanceof HTTPErrorResponse) {
      throw result;
    }

    return new GitHubUtil({
      authToken: tokenData.token,
      username: "oneuptime",
    }).getPullRequestFromJSONObject({
      pullRequest: result.data,
      organizationName: data.organizationName,
      repositoryName: data.repositoryName,
    });
  }

  /*
   * A code fix's pull request, opened by OneUptime itself rather than by the
   * Runner that pushed its branch (issue #8916): with a token of the
   * installation for that one repository that can open pull requests and
   * nothing else, which never leaves the server. So the token a Runner is
   * handed for the fix needs only to push.
   *
   * Ready for review, as a Runner opened it. When GitHub says one is open
   * for the branch already (422: a Runner asked again after an answer it did
   * not get), the open one is found and answered instead, so a fix opens
   * one pull request however often it is asked.
   */
  @CaptureSpan()
  public static async openFixPullRequest(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    baseBranchName: string;
    headBranchName: string;
    title: string;
    body: string;
  }): Promise<GitHubOpenedFixPullRequest> {
    const tokenData: GitHubInstallationToken =
      await GitHubUtil.getRepositoryAccessToken({
        installationId: data.installationId,
        organizationName: data.organizationName,
        repositoryName: data.repositoryName,
        permissions: { pull_requests: "write", metadata: "read" },
      });

    const headers: Headers = GitHubUtil.buildApiHeaders(tokenData.token);
    const repositoryApiUrl: string = `https://api.github.com/repos/${encodeURIComponent(
      data.organizationName,
    )}/${encodeURIComponent(data.repositoryName)}`;

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.post(
      {
        url: URL.fromString(`${repositoryApiUrl}/pulls`),
        data: {
          base: data.baseBranchName,
          head: data.headBranchName,
          title: data.title,
          body: data.body,
          draft: false,
        },
        headers: headers,
        options: { sameServerRedirectsOnly: true },
      },
    );

    if (!(result instanceof HTTPErrorResponse)) {
      return GitHubUtil.readOpenedFixPullRequest({
        pullRequest: result.data,
        title: data.title,
        isNew: true,
      });
    }

    if (
      result.statusCode === 422 &&
      GitHubUtil.describeGitHubError(result)
        .toLowerCase()
        .includes("already exists")
    ) {
      const existing: HTTPErrorResponse | HTTPResponse<JSONArray> =
        await API.get<JSONArray>({
          url: URL.fromString(`${repositoryApiUrl}/pulls`),
          headers: headers,
          params: {
            head: `${data.organizationName}:${data.headBranchName}`,
            base: data.baseBranchName,
            state: "open",
          },
          options: { sameServerRedirectsOnly: true },
        });

      if (
        !(existing instanceof HTTPErrorResponse) &&
        Array.isArray(existing.data) &&
        existing.data.length > 0
      ) {
        return GitHubUtil.readOpenedFixPullRequest({
          pullRequest: existing.data[0] as JSONObject,
          title: data.title,
          isNew: false,
        });
      }
    }

    throw new BadDataException(
      `GitHub did not open the pull request. ${GitHubUtil.describeGitHubError(result)}`,
    );
  }

  /*
   * Best-effort request for GitHub pull request reviewers (users and/or org
   * teams). Non-blocking: never throws on API or token errors so an already
   * opened pull request is never lost. When a batch request hits HTTP 422
   * (e.g. one stale or non-collaborator handle in CODEOWNERS) and more than
   * one reviewer was requested, retries each handle individually so valid
   * owners still receive the review request.
   */
  @CaptureSpan()
  public static async requestPullRequestReviewers(data: {
    installationId: string;
    organizationName: string;
    repositoryName: string;
    pullRequestNumber: number;
    reviewers?: ReadonlyArray<string> | undefined;
    teamReviewers?: ReadonlyArray<string> | undefined;
  }): Promise<CodeHostReviewerRequestResult> {
    const normalizeHandles: (
      items?: ReadonlyArray<string> | undefined,
    ) => Array<string> = (
      items?: ReadonlyArray<string> | undefined,
    ): Array<string> => {
      const unique: Array<string> = [];
      const seen: Set<string> = new Set<string>();

      for (const raw of items || []) {
        const cleaned: string = (raw || "").trim().replace(/^@+/, "");

        if (!cleaned) {
          continue;
        }

        const key: string = cleaned.toLowerCase();

        if (!seen.has(key)) {
          seen.add(key);
          unique.push(cleaned);
        }

        if (unique.length >= 15) {
          break;
        }
      }

      return unique;
    };

    const reviewers: Array<string> = normalizeHandles(data.reviewers);
    const teamReviewers: Array<string> = normalizeHandles(data.teamReviewers);

    if (reviewers.length === 0 && teamReviewers.length === 0) {
      return {
        requestedReviewers: [],
        requestedTeamReviewers: [],
      };
    }

    const pullNumber: number = Math.floor(data.pullRequestNumber);

    if (!Number.isSafeInteger(pullNumber) || pullNumber <= 0) {
      return {
        requestedReviewers: [],
        requestedTeamReviewers: [],
        error: "Invalid pull request number.",
      };
    }

    try {
      const tokenData: GitHubInstallationToken =
        await GitHubUtil.getRepositoryAccessToken({
          installationId: data.installationId,
          organizationName: data.organizationName,
          repositoryName: data.repositoryName,
          permissions: { pull_requests: "write", metadata: "read" },
        });

      const headers: Headers = GitHubUtil.buildApiHeaders(tokenData.token);
      const url: URL = URL.fromString(
        `https://api.github.com/repos/${encodeURIComponent(
          data.organizationName,
        )}/${encodeURIComponent(data.repositoryName)}/pulls/${pullNumber}/requested_reviewers`,
      );

      const postRequest: (
        body: JSONObject,
      ) => Promise<HTTPErrorResponse | HTTPResponse<JSONObject>> = async (
        body: JSONObject,
      ): Promise<HTTPErrorResponse | HTTPResponse<JSONObject>> => {
        return await API.post({
          url,
          data: body,
          headers,
          options: { sameServerRedirectsOnly: true },
        });
      };

      const batchBody: JSONObject = {
        ...(reviewers.length > 0 ? { reviewers } : {}),
        ...(teamReviewers.length > 0 ? { team_reviewers: teamReviewers } : {}),
      };

      const batchResult: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await postRequest(batchBody);

      if (!(batchResult instanceof HTTPErrorResponse)) {
        return {
          requestedReviewers: reviewers,
          requestedTeamReviewers: teamReviewers,
        };
      }

      const batchError: string = GitHubUtil.describeGitHubError(batchResult);

      /*
       * GitHub rejects the entire batch with 422 if a single handle is invalid,
       * is the PR author, or is not a collaborator. Retry individually so valid
       * owners still get requested.
       */
      if (
        batchResult.statusCode === 422 &&
        reviewers.length + teamReviewers.length > 1
      ) {
        const succeededReviewers: Array<string> = [];
        const succeededTeams: Array<string> = [];
        let firstError: string | undefined;

        for (const reviewer of reviewers) {
          const single: HTTPErrorResponse | HTTPResponse<JSONObject> =
            await postRequest({ reviewers: [reviewer] });

          if (single instanceof HTTPErrorResponse) {
            firstError = firstError || GitHubUtil.describeGitHubError(single);
          } else {
            succeededReviewers.push(reviewer);
          }
        }

        for (const team of teamReviewers) {
          const single: HTTPErrorResponse | HTTPResponse<JSONObject> =
            await postRequest({ team_reviewers: [team] });

          if (single instanceof HTTPErrorResponse) {
            firstError = firstError || GitHubUtil.describeGitHubError(single);
          } else {
            succeededTeams.push(team);
          }
        }

        if (firstError) {
          logger.warn(
            `GitHub partially requested reviewers for ${data.organizationName}/${data.repositoryName}#${pullNumber}: ${firstError}`,
          );
        }

        return {
          requestedReviewers: succeededReviewers,
          requestedTeamReviewers: succeededTeams,
          ...(firstError ? { error: firstError } : {}),
        };
      }

      logger.warn(
        `GitHub did not request reviewers for ${data.organizationName}/${data.repositoryName}#${pullNumber}: ${batchError}`,
      );

      return {
        requestedReviewers: [],
        requestedTeamReviewers: [],
        error: batchError,
      };
    } catch (error) {
      const message: string =
        error instanceof Error ? error.message : String(error);

      logger.warn(
        `Failed to request GitHub reviewers for ${data.organizationName}/${data.repositoryName}#${pullNumber}: ${message}`,
      );

      return {
        requestedReviewers: [],
        requestedTeamReviewers: [],
        error: message,
      };
    }
  }

  // A pull request GitHub answered with, as a fix records it.
  private static readOpenedFixPullRequest(data: {
    pullRequest: JSONObject;
    title: string;
    isNew: boolean;
  }): GitHubOpenedFixPullRequest {
    const number: number = Number(data.pullRequest["number"]);
    const id: number = Number(data.pullRequest["id"]);
    const htmlUrl: unknown = data.pullRequest["html_url"];

    if (
      !Number.isSafeInteger(number) ||
      number <= 0 ||
      typeof htmlUrl !== "string" ||
      !htmlUrl
    ) {
      throw new BadDataException(
        "GitHub answered with something that is not a pull request.",
      );
    }

    const authorLoginRaw: unknown = (
      data.pullRequest["user"] as JSONObject | undefined
    )?.["login"];
    const authorLogin: string =
      typeof authorLoginRaw === "string" ? authorLoginRaw.trim() : "";

    return {
      id: Number.isSafeInteger(id) && id > 0 ? id : number,
      number,
      htmlUrl,
      title:
        typeof data.pullRequest["title"] === "string" &&
        data.pullRequest["title"]
          ? (data.pullRequest["title"] as string)
          : data.title,
      isNew: data.isNew,
      ...(authorLogin ? { authorLogin } : {}),
    };
  }

  /*
   * GitHub's words for a refused request in one line: its top-level
   * `message` on a 422 is only ever "Validation Failed", and what a person
   * can act on ("A pull request already exists for acme:fix", an unknown
   * head) is in its `errors`.
   */
  public static describeGitHubError(response: HTTPErrorResponse): string {
    const parts: Array<string> = [];
    const errorData: JSONObject = (response.data as JSONObject) || {};
    const message: unknown = errorData["message"] || response.message;

    if (typeof message === "string" && message) {
      parts.push(message);
    }

    const errors: unknown = errorData["errors"];

    if (Array.isArray(errors)) {
      const details: string = errors
        .map((error: unknown): string => {
          if (typeof error === "string") {
            return error;
          }

          const errorObject: JSONObject = (error as JSONObject) || {};

          return typeof errorObject["message"] === "string"
            ? (errorObject["message"] as string)
            : [errorObject["field"], errorObject["code"]]
                .filter(Boolean)
                .join(" ");
        })
        .filter(Boolean)
        .join("; ");

      if (details) {
        parts.push(`(${details})`);
      }
    }

    return parts.join(" ") || `GitHub answered HTTP ${response.statusCode}`;
  }

  /*
   * True when a failed create-PR response is GitHub refusing the DRAFT state
   * specifically — an HTTP 422 whose message or errors name drafts, e.g.
   * "Draft pull requests are not supported in this repository."
   *
   * Every other 422 (a pull request already exists for this branch, an
   * invalid head, a validation failure) must NOT trigger the ready-for-review
   * retry: the retry would fail identically and the caller would be handed the
   * second error, which no longer describes the real problem.
   */
  public static isDraftNotSupportedError(response: HTTPErrorResponse): boolean {
    if (response.statusCode !== 422) {
      return false;
    }

    const errorData: JSONObject = (response.data as JSONObject) || {};

    const textParts: Array<string> = [
      (errorData["message"] as string) || "",
      JSON.stringify(errorData["errors"] || ""),
    ];

    return textParts.join(" ").toLowerCase().includes("draft");
  }

  /*
   * Every blob path in a tree mapped to its git file mode, so a rewrite can
   * preserve the mode instead of flattening everything to 100644. Recursive
   * because the caller writes nested paths.
   *
   * A truncated response (a tree too large for one page) is not an error here:
   * a path we cannot see its mode for simply falls back to the 100644 default,
   * which is the same behaviour as treating it as a new file.
   */
  /*
   * Every entry of a tree, by its path: its mode, its type and its object's
   * SHA - and whether GitHub listed it whole, which it does not for a tree
   * of more entries than it answers at once.
   */
  private static async getTreeEntries(data: {
    repoApiUrl: string;
    headers: Headers;
    treeSha: string;
  }): Promise<GitHubTreeEntries> {
    const entries: Map<string, GitHubTreeEntry> = new Map<
      string,
      GitHubTreeEntry
    >();

    const result: HTTPErrorResponse | HTTPResponse<JSONObject> = await API.get({
      url: URL.fromString(
        `${data.repoApiUrl}/git/trees/${data.treeSha}?recursive=1`,
      ),
      headers: data.headers,
    });

    if (result instanceof HTTPErrorResponse) {
      throw result;
    }

    const tree: JSONArray = (result.data["tree"] as JSONArray) || [];

    for (const entry of tree) {
      const entryData: JSONObject = entry as JSONObject;
      const path: string = entryData["path"] as string;
      const mode: string = entryData["mode"] as string;

      if (path && mode) {
        entries.set(path, {
          mode,
          type: (entryData["type"] as string) || "",
          sha: (entryData["sha"] as string) || "",
        });
      }
    }

    return { entries, isTruncated: result.data["truncated"] === true };
  }

  private static buildApiHeaders(token: string): Headers {
    return {
      Authorization: `Bearer ${token}`,
      Accept: "application/vnd.github+json",
      "X-GitHub-Api-Version": "2022-11-28",
    };
  }

  /**
   * Verifies a GitHub webhook signature
   * @param payload - The raw request body
   * @param signature - The X-Hub-Signature-256 header value
   * @returns true if signature is valid
   */
  public static verifyWebhookSignature(
    payload: string,
    signature: string,
  ): boolean {
    /*
     * Fail closed. This used to return true when the secret was unset, which
     * made the webhook endpoint fully unauthenticated on any instance that had
     * not configured one — and the handler acts on what it is sent: the
     * `installation.deleted` branch clears installation IDs across every
     * tenant, and `installation_repositories` triggers repository imports. An
     * unconfigured secret is a misconfiguration to surface, not a check to
     * skip.
     */
    if (!GitHubAppWebhookSecret) {
      logger.error(
        "Rejecting GitHub webhook: GITHUB_APP_WEBHOOK_SECRET is not set, so the payload's signature cannot be verified. Set it to the webhook secret configured in the GitHub App settings.",
      );
      return false;
    }

    const expectedSignature: string = `sha256=${crypto
      .createHmac("sha256", GitHubAppWebhookSecret)
      .update(payload)
      .digest("hex")}`;

    try {
      return crypto.timingSafeEqual(
        Buffer.from(signature) as Uint8Array,
        Buffer.from(expectedSignature) as Uint8Array,
      );
    } catch {
      return false;
    }
  }

  /**
   * Gets the GitHub App installation URL for a project to install the app
   * @returns The installation URL
   */
  public static getAppInstallationUrl(): string {
    if (!GitHubAppId) {
      throw new BadDataException(
        "GITHUB_APP_ID environment variable is not set",
      );
    }

    /*
     * This is the standard GitHub App installation URL format
     * The app slug would typically come from another env var, but we can use the client ID approach
     */
    return `https://github.com/apps`;
  }
}
