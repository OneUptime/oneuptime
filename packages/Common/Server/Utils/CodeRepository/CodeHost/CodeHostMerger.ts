import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import {
  AutoMergeGateDecision,
  AutonomyTrustLevelHelper,
  CodeHostMergeMethod,
  DEFAULT_AUTO_MERGE_METHOD,
} from "../../../../Types/AI/AutonomyTrustLevel";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import Headers from "../../../../Types/API/Headers";
import URL from "../../../../Types/API/URL";
import { CodeHost } from "../../../../Types/CodeRepository/CodeHost";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import API from "../../../../Utils/API";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import AutoMergeEligibilityGate, {
  AutoMergeApprovalTokenVerification,
} from "../../AI/CodeFix/AutoMergeEligibilityGate";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import GitHubUtil, { GitHubInstallationToken } from "../GitHub/GitHub";
import GitHubInstallationBinding from "../GitHub/GitHubInstallationBinding";
import CodeHostAccess, {
  CODE_HOST_REPOSITORY_SELECT,
  CodeHostConnectionApi,
} from "./CodeHostAccess";
import { CodeHostApiAnswer } from "./CodeHostApiClient";
import CodeHostHttp, {
  CodeHostHttpError,
  CodeHostHttpErrorKind,
} from "./CodeHostHttp";
import CodeHostText from "./CodeHostText";
import ForgejoApi from "./ForgejoApi";
import GitLabApi from "./GitLabApi";

/*
 * GUARDED PULL REQUEST MERGE ADAPTER (Issue #13221).
 *
 * Executes Level 3 Policy-Gated Auto-Merge across GitHub, GitLab, and
 * Forgejo/Gitea with strict defense-in-depth invariants:
 *
 *   1. Mandatory AutoMergeEligibilityGate approval token: refuses to touch
 *      any code host unless a valid, unexpired, HMAC-verified approval token
 *      for the exact (projectId, codeRepositoryId, pullRequestNumber,
 *      expectedHeadSha) is supplied.
 *   2. Mandatory expectedHeadSha SHA lock: validates full commit SHA format,
 *      reads the live pull/merge request from the host FIRST, refuses if
 *      live head SHA differs from expectedHeadSha, AND passes the host's
 *      native atomic SHA lock (`sha` on GitHub/GitLab, `head_commit_id` on
 *      Forgejo/Gitea) on the merge request itself so a concurrent push
 *      between GET and merge fails atomically (HTTP 409).
 *   3. Refuses draft/WIP, closed, already-merged, fork, conflicted, dirty,
 *      blocked, behind, or unmergeable pull/merge requests.
 *   4. Dry-run mode runs every gate, SHA, and live host check without
 *      sending the mutating merge request (and requests read-only GitHub
 *      token scope).
 *   5. Respects all OneUptime egress/SSRF rules: GitLab and Forgejo/Gitea
 *      go exclusively through CodeHostAccess -> CodeHostApiClient ->
 *      CodeHostHttp (DataSourceEgressGuard); GitHub verifies project-bound
 *      installation via GitHubInstallationBinding and uses
 *      sameServerRedirectsOnly: true.
 */

export enum CodeHostMergeRefusalCode {
  GateNotApproved = "gate_not_approved",
  InvalidApprovalToken = "invalid_approval_token",
  ApprovalTokenExpired = "approval_token_expired",
  ApprovalTokenMismatch = "approval_token_mismatch",
  InvalidInput = "invalid_input",
  TenantMismatch = "tenant_mismatch",
  InvalidHeadSha = "invalid_head_sha",
  RepositoryNotFound = "repository_not_found",
  HostNotSupported = "host_not_supported",
  HostNotReached = "host_not_reached",
  PullRequestNotOpen = "pull_request_not_open",
  PullRequestAlreadyMerged = "pull_request_already_merged",
  PullRequestIsDraft = "pull_request_is_draft",
  PullRequestFromFork = "pull_request_from_fork",
  HeadShaMismatch = "head_sha_mismatch",
  PullRequestNotMergeable = "pull_request_not_mergeable",
  MergeConflict = "merge_conflict",
  HostRejected = "host_rejected",
  NetworkError = "network_error",
}

export interface CodeHostLivePullRequestStatus {
  provider: CodeRepositoryType;
  pullRequestNumber: number;
  isOpen: boolean;
  isMerged: boolean;
  isDraft: boolean;
  isFromFork: boolean;
  headSha: string;
  baseRefName: string;
  mergeable: boolean | null;
  mergeableState: string | null;
  hasConflicts: boolean;
  htmlUrl: string;
}

export interface CodeHostMergeRequest {
  projectId: ObjectID | string;
  codeRepositoryId: ObjectID | string;
  pullRequestNumber: number;
  expectedHeadSha: string;
  gateDecision: AutoMergeGateDecision | null | undefined;
  mergeMethod?: CodeHostMergeMethod | undefined;
  deleteSourceBranch?: boolean | undefined;
  commitTitle?: string | undefined;
  commitMessage?: string | undefined;
  dryRun?: boolean | undefined;
  now?: Date | undefined;
}

export interface CodeHostMergeResult {
  merged: boolean;
  dryRun: boolean;
  wouldMerge: boolean;
  provider?: CodeRepositoryType | undefined;
  pullRequestNumber: number;
  expectedHeadSha: string;
  observedHeadSha?: string | undefined;
  mergeCommitSha?: string | undefined;
  htmlUrl?: string | undefined;
  refusalCode?: CodeHostMergeRefusalCode | undefined;
  reason: string;
  liveStatus?: CodeHostLivePullRequestStatus | undefined;
  approvalTokenId?: string | undefined;
  policyAuditRecordId?: string | undefined;
}

const GITHUB_DISALLOWED_MERGEABLE_STATES: ReadonlySet<string> = new Set<string>(
  ["dirty", "blocked", "behind", "unstable", "draft", "unknown"],
);

const GITLAB_DISALLOWED_MERGE_STATUSES: ReadonlySet<string> = new Set<string>([
  "cannot_be_merged",
  "cannot_be_merged_recheck",
  "checking",
  "unchecked",
]);

const GITLAB_ALLOWED_DETAILED_MERGE_STATUSES: ReadonlySet<string> =
  new Set<string>(["mergeable"]);

const GITLAB_WIP_PREFIX: RegExp = /^(?:draft:|wip:|\[wip\])/i;

function normalizeUuid(
  value: ObjectID | string | null | undefined,
): string | null {
  if (value === null || value === undefined) {
    return null;
  }

  const trimmed: string = value.toString().trim().toLowerCase();

  return ObjectID.isValidUUID(trimmed) ? trimmed : null;
}

function asObject(value: unknown): JSONObject | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  return value as JSONObject;
}

function describeGitHubHttpError(
  error: HTTPErrorResponse,
  secrets: Array<string>,
): string {
  const data: JSONObject | null = asObject(error.data);
  const message: string = CodeHostText.readString(data?.["message"]);

  return CodeHostHttp.clean(
    message || error.message || `GitHub returned HTTP ${error.statusCode}`,
    secrets,
  );
}

function normalizeMergeMethod(
  method: CodeHostMergeMethod | undefined,
): CodeHostMergeMethod {
  if (method === "merge" || method === "rebase" || method === "squash") {
    return method;
  }

  return DEFAULT_AUTO_MERGE_METHOD;
}

function looksLikeHeadShaMismatchMessage(message: string): boolean {
  const lower: string = message.toLowerCase();

  return (
    lower.includes("head branch was modified") ||
    lower.includes("sha") ||
    lower.includes("head_commit_id") ||
    lower.includes("does not match")
  );
}

export default class CodeHostMerger {
  /*
   * Loads the repository (strictly scoped to request.projectId) and performs
   * a guarded, SHA-locked pull/merge request merge.
   */
  @CaptureSpan()
  public static async mergePullRequest(
    request: CodeHostMergeRequest,
  ): Promise<CodeHostMergeResult> {
    const preflightFailure: CodeHostMergeResult | null =
      this.validatePreflight(request);

    if (preflightFailure) {
      return preflightFailure;
    }

    const projectId: string = normalizeUuid(request.projectId)!;
    const codeRepositoryId: string = normalizeUuid(request.codeRepositoryId)!;
    const expectedHeadSha: string = AutonomyTrustLevelHelper.normalizeCommitSha(
      request.expectedHeadSha,
    )!;
    const pullRequestNumber: number = Math.floor(request.pullRequestNumber);
    const dryRun: boolean = request.dryRun === true;

    let repository: CodeRepository | null;

    try {
      repository = await CodeRepositoryService.findOneBy({
        query: {
          _id: codeRepositoryId,
          projectId: new ObjectID(projectId),
        },
        select: CODE_HOST_REPOSITORY_SELECT,
        props: { isRoot: true },
      });
    } catch (error) {
      return {
        merged: false,
        dryRun,
        wouldMerge: false,
        pullRequestNumber,
        expectedHeadSha,
        refusalCode: CodeHostMergeRefusalCode.NetworkError,
        reason: `Could not load code repository metadata: ${
          error instanceof Error ? error.message : String(error)
        }`,
        approvalTokenId: request.gateDecision?.approvalToken?.tokenId,
        policyAuditRecordId:
          request.gateDecision?.approvalToken?.policyAuditRecordId,
      };
    }

    if (!repository) {
      return {
        merged: false,
        dryRun,
        wouldMerge: false,
        pullRequestNumber,
        expectedHeadSha,
        refusalCode: CodeHostMergeRefusalCode.RepositoryNotFound,
        reason: "Code repository was not found in this project.",
        approvalTokenId: request.gateDecision?.approvalToken?.tokenId,
        policyAuditRecordId:
          request.gateDecision?.approvalToken?.policyAuditRecordId,
      };
    }

    return await this.mergeForRepository(repository, request);
  }

  /*
   * Executes a guarded, SHA-locked pull/merge request merge for an already
   * loaded CodeRepository row (validating strict tenant + repo ownership).
   */
  @CaptureSpan()
  public static async mergeForRepository(
    repository: CodeRepository,
    request: CodeHostMergeRequest,
  ): Promise<CodeHostMergeResult> {
    const preflightFailure: CodeHostMergeResult | null =
      this.validatePreflight(request);

    if (preflightFailure) {
      return preflightFailure;
    }

    const projectId: string = normalizeUuid(request.projectId)!;
    const codeRepositoryId: string = normalizeUuid(request.codeRepositoryId)!;
    const expectedHeadSha: string = AutonomyTrustLevelHelper.normalizeCommitSha(
      request.expectedHeadSha,
    )!;
    const pullRequestNumber: number = Math.floor(request.pullRequestNumber);
    const dryRun: boolean = request.dryRun === true;
    const mergeMethod: CodeHostMergeMethod = normalizeMergeMethod(
      request.mergeMethod,
    );
    const deleteSourceBranch: boolean = request.deleteSourceBranch !== false;
    const approvalTokenId: string | undefined =
      request.gateDecision?.approvalToken?.tokenId;
    const policyAuditRecordId: string | undefined =
      request.gateDecision?.approvalToken?.policyAuditRecordId;

    const repoProjectId: string | null = normalizeUuid(repository.projectId);
    const repoId: string | null = normalizeUuid(
      repository.id || repository._id,
    );

    if (
      !repoProjectId ||
      repoProjectId !== projectId ||
      (repoId && repoId !== codeRepositoryId)
    ) {
      return {
        merged: false,
        dryRun,
        wouldMerge: false,
        pullRequestNumber,
        expectedHeadSha,
        refusalCode: CodeHostMergeRefusalCode.TenantMismatch,
        reason:
          "Repository ownership does not match the requested project or repository ID.",
        approvalTokenId,
        policyAuditRecordId,
      };
    }

    const provider: CodeRepositoryType = CodeHost.readType(
      repository.repositoryHostedAt,
    );

    if (provider === CodeRepositoryType.Git) {
      return {
        merged: false,
        dryRun,
        wouldMerge: false,
        provider,
        pullRequestNumber,
        expectedHeadSha,
        refusalCode: CodeHostMergeRefusalCode.HostNotSupported,
        reason:
          "Plain Git repositories do not provide a pull request merge API.",
        approvalTokenId,
        policyAuditRecordId,
      };
    }

    if (provider === CodeRepositoryType.GitHub) {
      return await this.mergeOnGitHub({
        repository,
        projectId,
        pullRequestNumber,
        expectedHeadSha,
        mergeMethod,
        commitTitle: request.commitTitle,
        commitMessage: request.commitMessage,
        dryRun,
        approvalTokenId,
        policyAuditRecordId,
      });
    }

    const api: CodeHostConnectionApi | null =
      await CodeHostAccess.getConnectionApi(repository);

    if (!api) {
      return {
        merged: false,
        dryRun,
        wouldMerge: false,
        provider,
        pullRequestNumber,
        expectedHeadSha,
        refusalCode: CodeHostMergeRefusalCode.HostNotReached,
        reason:
          "The repository's code host connection is unavailable or unreachable from the server.",
        approvalTokenId,
        policyAuditRecordId,
      };
    }

    if (api.gitLab) {
      return await this.mergeOnGitLab({
        api,
        gitLab: api.gitLab,
        pullRequestNumber,
        expectedHeadSha,
        mergeMethod,
        deleteSourceBranch,
        commitMessage: request.commitMessage,
        dryRun,
        approvalTokenId,
        policyAuditRecordId,
      });
    }

    if (api.forgejo) {
      return await this.mergeOnForgejo({
        api,
        forgejo: api.forgejo,
        pullRequestNumber,
        expectedHeadSha,
        mergeMethod,
        deleteSourceBranch,
        commitTitle: request.commitTitle,
        commitMessage: request.commitMessage,
        dryRun,
        approvalTokenId,
        policyAuditRecordId,
      });
    }

    return {
      merged: false,
      dryRun,
      wouldMerge: false,
      provider,
      pullRequestNumber,
      expectedHeadSha,
      refusalCode: CodeHostMergeRefusalCode.HostNotReached,
      reason:
        "No supported code host merge client is available for this repository.",
      approvalTokenId,
      policyAuditRecordId,
    };
  }

  /*
   * Pure check on a live PR status snapshot: enforces open, non-draft,
   * non-fork, exact head SHA match, zero conflicts, and mergeable state.
   */
  public static evaluateLiveStatus(data: {
    live: CodeHostLivePullRequestStatus;
    expectedHeadSha: string;
  }): {
    eligible: boolean;
    refusalCode?: CodeHostMergeRefusalCode | undefined;
    reason: string;
  } {
    const { live } = data;
    const expectedSha: string = data.expectedHeadSha.trim().toLowerCase();
    const observedSha: string = (live.headSha || "").trim().toLowerCase();

    if (live.isMerged) {
      return {
        eligible: false,
        refusalCode: CodeHostMergeRefusalCode.PullRequestAlreadyMerged,
        reason: `Pull request #${live.pullRequestNumber} is already merged.`,
      };
    }

    if (!live.isOpen) {
      return {
        eligible: false,
        refusalCode: CodeHostMergeRefusalCode.PullRequestNotOpen,
        reason: `Pull request #${live.pullRequestNumber} is closed and cannot be merged.`,
      };
    }

    if (live.isDraft) {
      return {
        eligible: false,
        refusalCode: CodeHostMergeRefusalCode.PullRequestIsDraft,
        reason: `Pull request #${live.pullRequestNumber} is a draft / work-in-progress and cannot be auto-merged.`,
      };
    }

    if (live.isFromFork) {
      return {
        eligible: false,
        refusalCode: CodeHostMergeRefusalCode.PullRequestFromFork,
        reason: `Pull request #${live.pullRequestNumber} comes from a fork and cannot be auto-merged.`,
      };
    }

    if (!observedSha || observedSha !== expectedSha) {
      return {
        eligible: false,
        refusalCode: CodeHostMergeRefusalCode.HeadShaMismatch,
        reason: `Head commit SHA mismatch: expected ${expectedSha.slice(0, 12)}, but live pull request #${live.pullRequestNumber} is at ${observedSha ? observedSha.slice(0, 12) : "unknown"}.`,
      };
    }

    if (live.hasConflicts) {
      return {
        eligible: false,
        refusalCode: CodeHostMergeRefusalCode.MergeConflict,
        reason: `Pull request #${live.pullRequestNumber} has merge conflicts.`,
      };
    }

    if (live.mergeable === false) {
      return {
        eligible: false,
        refusalCode: CodeHostMergeRefusalCode.PullRequestNotMergeable,
        reason: `Pull request #${live.pullRequestNumber} is reported as not mergeable by ${live.provider}.`,
      };
    }

    const normalizedState: string = (live.mergeableState || "")
      .trim()
      .toLowerCase();

    if (
      live.provider === CodeRepositoryType.GitHub &&
      normalizedState &&
      GITHUB_DISALLOWED_MERGEABLE_STATES.has(normalizedState)
    ) {
      return {
        eligible: false,
        refusalCode:
          normalizedState === "dirty"
            ? CodeHostMergeRefusalCode.MergeConflict
            : CodeHostMergeRefusalCode.PullRequestNotMergeable,
        reason: `GitHub reports pull request #${live.pullRequestNumber} mergeable_state="${normalizedState}".`,
      };
    }

    if (live.provider === CodeRepositoryType.GitLab && normalizedState) {
      if (GITLAB_DISALLOWED_MERGE_STATUSES.has(normalizedState)) {
        return {
          eligible: false,
          refusalCode: CodeHostMergeRefusalCode.PullRequestNotMergeable,
          reason: `GitLab reports merge request !${live.pullRequestNumber} merge status "${normalizedState}".`,
        };
      }

      if (
        normalizedState !== "can_be_merged" &&
        !GITLAB_ALLOWED_DETAILED_MERGE_STATUSES.has(normalizedState)
      ) {
        return {
          eligible: false,
          refusalCode:
            normalizedState === "conflict"
              ? CodeHostMergeRefusalCode.MergeConflict
              : CodeHostMergeRefusalCode.PullRequestNotMergeable,
          reason: `GitLab reports merge request !${live.pullRequestNumber} detailed_merge_status="${normalizedState}".`,
        };
      }
    }

    return {
      eligible: true,
      reason: `Pull request #${live.pullRequestNumber} is open, mergeable, and matches expectedHeadSha ${expectedSha.slice(0, 12)}.`,
    };
  }

  private static validatePreflight(
    request: CodeHostMergeRequest,
  ): CodeHostMergeResult | null {
    const dryRun: boolean = request?.dryRun === true;
    const rawPrNumber: number = Number(request?.pullRequestNumber);
    const prNumber: number =
      Number.isSafeInteger(rawPrNumber) && rawPrNumber > 0 ? rawPrNumber : 0;
    const rawExpectedSha: string =
      typeof request?.expectedHeadSha === "string"
        ? request.expectedHeadSha.trim()
        : "";

    if (!request || typeof request !== "object") {
      return {
        merged: false,
        dryRun,
        wouldMerge: false,
        pullRequestNumber: 0,
        expectedHeadSha: "",
        refusalCode: CodeHostMergeRefusalCode.InvalidInput,
        reason: "Merge request must be an object.",
      };
    }

    const projectId: string | null = normalizeUuid(request.projectId);
    const codeRepositoryId: string | null = normalizeUuid(
      request.codeRepositoryId,
    );

    if (!projectId || !codeRepositoryId || prNumber <= 0) {
      return {
        merged: false,
        dryRun,
        wouldMerge: false,
        pullRequestNumber: prNumber,
        expectedHeadSha: rawExpectedSha,
        refusalCode: CodeHostMergeRefusalCode.InvalidInput,
        reason:
          "Valid projectId, codeRepositoryId, and positive pullRequestNumber are required.",
      };
    }

    const normalizedSha: string | null =
      AutonomyTrustLevelHelper.normalizeCommitSha(request.expectedHeadSha);

    if (!normalizedSha) {
      return {
        merged: false,
        dryRun,
        wouldMerge: false,
        pullRequestNumber: prNumber,
        expectedHeadSha: rawExpectedSha,
        refusalCode: CodeHostMergeRefusalCode.InvalidHeadSha,
        reason:
          "A full 40- or 64-character hexadecimal expectedHeadSha is mandatory before merging.",
      };
    }

    if (!request.gateDecision || request.gateDecision.allowed !== true) {
      return {
        merged: false,
        dryRun,
        wouldMerge: false,
        pullRequestNumber: prNumber,
        expectedHeadSha: normalizedSha,
        refusalCode: CodeHostMergeRefusalCode.GateNotApproved,
        reason:
          "Refusing to merge: AutoMergeEligibilityGate did not grant an approved decision.",
      };
    }

    const verification: AutoMergeApprovalTokenVerification =
      AutoMergeEligibilityGate.verifyApprovalToken({
        token: request.gateDecision.approvalToken,
        projectId,
        codeRepositoryId,
        pullRequestNumber: prNumber,
        expectedHeadSha: normalizedSha,
        now: request.now,
      });

    if (!verification.valid) {
      const refusalCode: CodeHostMergeRefusalCode = verification.expired
        ? CodeHostMergeRefusalCode.ApprovalTokenExpired
        : verification.mismatch
          ? CodeHostMergeRefusalCode.ApprovalTokenMismatch
          : CodeHostMergeRefusalCode.InvalidApprovalToken;

      return {
        merged: false,
        dryRun,
        wouldMerge: false,
        pullRequestNumber: prNumber,
        expectedHeadSha: normalizedSha,
        refusalCode,
        reason:
          verification.reason ||
          "Refusing to merge: invalid AutoMergeEligibilityGate approval token.",
      };
    }

    return null;
  }

  private static async mergeOnGitHub(data: {
    repository: CodeRepository;
    projectId: string;
    pullRequestNumber: number;
    expectedHeadSha: string;
    mergeMethod: CodeHostMergeMethod;
    commitTitle?: string | undefined;
    commitMessage?: string | undefined;
    dryRun: boolean;
    approvalTokenId?: string | undefined;
    policyAuditRecordId?: string | undefined;
  }): Promise<CodeHostMergeResult> {
    const owner: string = (data.repository.organizationName || "").trim();
    const repo: string = (data.repository.repositoryName || "").trim();
    const boundInstallationId: string | null =
      await GitHubInstallationBinding.getBoundInstallationId(
        new ObjectID(data.projectId),
      );

    if (
      !boundInstallationId ||
      data.repository.gitHubAppInstallationId !== boundInstallationId ||
      !owner ||
      !repo
    ) {
      return {
        merged: false,
        dryRun: data.dryRun,
        wouldMerge: false,
        provider: CodeRepositoryType.GitHub,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        refusalCode: CodeHostMergeRefusalCode.HostNotReached,
        reason:
          "GitHub App installation is not bound to this project or repository coordinates are incomplete.",
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    let token: string;

    try {
      const tokenData: GitHubInstallationToken =
        await GitHubUtil.getRepositoryAccessToken({
          installationId: boundInstallationId,
          organizationName: owner,
          repositoryName: repo,
          permissions: data.dryRun
            ? { pull_requests: "read", metadata: "read" }
            : { contents: "write", pull_requests: "write", metadata: "read" },
        });
      token = tokenData.token;
    } catch (error) {
      return {
        merged: false,
        dryRun: data.dryRun,
        wouldMerge: false,
        provider: CodeRepositoryType.GitHub,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        refusalCode: CodeHostMergeRefusalCode.HostNotReached,
        reason: `Could not mint GitHub installation token: ${
          error instanceof Error ? error.message : String(error)
        }`,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    const headers: Headers = {
      Authorization: `Bearer ${token}`,
      Accept: "application/vnd.github+json",
      "X-GitHub-Api-Version": "2022-11-28",
    };
    const prBaseUrl: string = `https://api.github.com/repos/${encodeURIComponent(
      owner,
    )}/${encodeURIComponent(repo)}/pulls/${data.pullRequestNumber}`;

    let getResponse: HTTPErrorResponse | HTTPResponse<JSONObject>;

    try {
      getResponse = await API.get<JSONObject>({
        url: URL.fromString(prBaseUrl),
        headers,
        options: { sameServerRedirectsOnly: true },
      });
    } catch (error) {
      return {
        merged: false,
        dryRun: data.dryRun,
        wouldMerge: false,
        provider: CodeRepositoryType.GitHub,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        refusalCode: CodeHostMergeRefusalCode.NetworkError,
        reason: `GitHub request failed while reading pull request #${data.pullRequestNumber}: ${CodeHostHttp.clean(
          error instanceof Error ? error.message : String(error),
          [token],
        )}`,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    if (getResponse instanceof HTTPErrorResponse) {
      return {
        merged: false,
        dryRun: data.dryRun,
        wouldMerge: false,
        provider: CodeRepositoryType.GitHub,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        refusalCode:
          getResponse.statusCode >= 500
            ? CodeHostMergeRefusalCode.NetworkError
            : CodeHostMergeRefusalCode.HostRejected,
        reason: `GitHub refused reading pull request #${data.pullRequestNumber}: ${describeGitHubHttpError(getResponse, [token])}`,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    const prData: JSONObject = asObject(getResponse.data) || {};
    const head: JSONObject = asObject(prData["head"]) || {};
    const base: JSONObject = asObject(prData["base"]) || {};
    const headRepo: JSONObject | null = asObject(head["repo"]);
    const headRepoFullName: string = CodeHostText.readString(
      headRepo?.["full_name"],
    );
    const isFromFork: boolean =
      !headRepoFullName ||
      headRepoFullName.toLowerCase() !== `${owner}/${repo}`.toLowerCase();

    const mergeableRaw: unknown = prData["mergeable"];
    const mergeableStateRaw: string = CodeHostText.readString(
      prData["mergeable_state"],
    );

    const liveStatus: CodeHostLivePullRequestStatus = {
      provider: CodeRepositoryType.GitHub,
      pullRequestNumber: data.pullRequestNumber,
      isOpen: CodeHostText.readString(prData["state"]).toLowerCase() === "open",
      isMerged: prData["merged"] === true || Boolean(prData["merged_at"]),
      isDraft: prData["draft"] === true,
      isFromFork,
      headSha: CodeHostText.readString(head["sha"]),
      baseRefName: CodeHostText.readString(base["ref"]),
      mergeable: typeof mergeableRaw === "boolean" ? mergeableRaw : null,
      mergeableState: mergeableStateRaw || null,
      hasConflicts: mergeableStateRaw.toLowerCase() === "dirty",
      htmlUrl:
        CodeHostText.readString(prData["html_url"]) ||
        `https://github.com/${owner}/${repo}/pull/${data.pullRequestNumber}`,
    };

    const liveCheck: {
      eligible: boolean;
      refusalCode?: CodeHostMergeRefusalCode | undefined;
      reason: string;
    } = this.evaluateLiveStatus({
      live: liveStatus,
      expectedHeadSha: data.expectedHeadSha,
    });

    if (!liveCheck.eligible) {
      return {
        merged: false,
        dryRun: data.dryRun,
        wouldMerge: false,
        provider: CodeRepositoryType.GitHub,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha || undefined,
        htmlUrl: liveStatus.htmlUrl,
        refusalCode: liveCheck.refusalCode,
        reason: liveCheck.reason,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    if (data.dryRun) {
      return {
        merged: false,
        dryRun: true,
        wouldMerge: true,
        provider: CodeRepositoryType.GitHub,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha,
        htmlUrl: liveStatus.htmlUrl,
        reason: `Dry run passed: ${liveCheck.reason}`,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    let mergeResponse: HTTPErrorResponse | HTTPResponse<JSONObject>;

    try {
      mergeResponse = await API.put<JSONObject>({
        url: URL.fromString(`${prBaseUrl}/merge`),
        data: {
          sha: data.expectedHeadSha,
          merge_method: data.mergeMethod,
          ...(data.commitTitle ? { commit_title: data.commitTitle } : {}),
          ...(data.commitMessage ? { commit_message: data.commitMessage } : {}),
        },
        headers,
        options: { sameServerRedirectsOnly: true },
      });
    } catch (error) {
      return {
        merged: false,
        dryRun: false,
        wouldMerge: false,
        provider: CodeRepositoryType.GitHub,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha,
        htmlUrl: liveStatus.htmlUrl,
        refusalCode: CodeHostMergeRefusalCode.NetworkError,
        reason: `GitHub merge request failed with network error: ${CodeHostHttp.clean(
          error instanceof Error ? error.message : String(error),
          [token],
        )}`,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    if (mergeResponse instanceof HTTPErrorResponse) {
      const errorDetail: string = describeGitHubHttpError(mergeResponse, [
        token,
      ]);
      const refusalCode: CodeHostMergeRefusalCode =
        mergeResponse.statusCode === 409
          ? looksLikeHeadShaMismatchMessage(errorDetail)
            ? CodeHostMergeRefusalCode.HeadShaMismatch
            : CodeHostMergeRefusalCode.MergeConflict
          : mergeResponse.statusCode === 405
            ? CodeHostMergeRefusalCode.PullRequestNotMergeable
            : mergeResponse.statusCode >= 500
              ? CodeHostMergeRefusalCode.NetworkError
              : CodeHostMergeRefusalCode.HostRejected;

      return {
        merged: false,
        dryRun: false,
        wouldMerge: false,
        provider: CodeRepositoryType.GitHub,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha,
        htmlUrl: liveStatus.htmlUrl,
        refusalCode,
        reason: `GitHub refused merging pull request #${data.pullRequestNumber}: ${errorDetail}`,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    const mergeData: JSONObject = asObject(mergeResponse.data) || {};
    const merged: boolean = mergeData["merged"] === true;
    const mergeCommitSha: string = CodeHostText.readString(mergeData["sha"]);

    if (!merged) {
      return {
        merged: false,
        dryRun: false,
        wouldMerge: false,
        provider: CodeRepositoryType.GitHub,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha,
        htmlUrl: liveStatus.htmlUrl,
        refusalCode: CodeHostMergeRefusalCode.PullRequestNotMergeable,
        reason: `GitHub returned merged=false for pull request #${data.pullRequestNumber}.`,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    return {
      merged: true,
      dryRun: false,
      wouldMerge: true,
      provider: CodeRepositoryType.GitHub,
      pullRequestNumber: data.pullRequestNumber,
      expectedHeadSha: data.expectedHeadSha,
      observedHeadSha: liveStatus.headSha,
      ...(mergeCommitSha ? { mergeCommitSha } : {}),
      htmlUrl: liveStatus.htmlUrl,
      reason: `Merged GitHub pull request #${data.pullRequestNumber} at locked SHA ${data.expectedHeadSha.slice(0, 12)}.`,
      liveStatus,
      approvalTokenId: data.approvalTokenId,
      policyAuditRecordId: data.policyAuditRecordId,
    };
  }

  private static async mergeOnGitLab(data: {
    api: CodeHostConnectionApi;
    gitLab: GitLabApi;
    pullRequestNumber: number;
    expectedHeadSha: string;
    mergeMethod: CodeHostMergeMethod;
    deleteSourceBranch: boolean;
    commitMessage?: string | undefined;
    dryRun: boolean;
    approvalTokenId?: string | undefined;
    policyAuditRecordId?: string | undefined;
  }): Promise<CodeHostMergeResult> {
    const projectPath: string = GitLabApi.projectPath(data.api.gitLabProject);
    const mrPath: string = `${projectPath}/merge_requests/${data.pullRequestNumber}`;

    let getAnswer: CodeHostApiAnswer;

    try {
      getAnswer = await data.api.call(() => {
        return data.gitLab.getClient().getJson(mrPath);
      });
    } catch (error) {
      return this.mapCodeHostError({
        provider: CodeRepositoryType.GitLab,
        error,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        dryRun: data.dryRun,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      });
    }

    const mr: JSONObject = asObject(getAnswer.json) || {};
    const state: string = CodeHostText.readString(mr["state"]).toLowerCase();
    const title: string = CodeHostText.readString(mr["title"]);
    const diffRefs: JSONObject | null = asObject(mr["diff_refs"]);
    const headSha: string =
      CodeHostText.readString(mr["sha"]) ||
      CodeHostText.readString(diffRefs?.["head_sha"]);
    const sourceProjectId: string = CodeHostText.readId(
      mr["source_project_id"],
    );
    const targetProjectId: string = CodeHostText.readId(
      mr["target_project_id"],
    );
    const isFromFork: boolean = Boolean(
      sourceProjectId && targetProjectId && sourceProjectId !== targetProjectId,
    );
    const detailedMergeStatus: string = CodeHostText.readString(
      mr["detailed_merge_status"],
    );
    const mergeStatus: string = CodeHostText.readString(mr["merge_status"]);
    const effectiveMergeState: string | null =
      detailedMergeStatus || mergeStatus || null;
    const hasConflicts: boolean = mr["has_conflicts"] === true;

    const liveStatus: CodeHostLivePullRequestStatus = {
      provider: CodeRepositoryType.GitLab,
      pullRequestNumber: data.pullRequestNumber,
      isOpen: state === "opened",
      isMerged: state === "merged",
      isDraft:
        mr["draft"] === true ||
        mr["work_in_progress"] === true ||
        GITLAB_WIP_PREFIX.test(title.trim()),
      isFromFork,
      headSha,
      baseRefName: CodeHostText.readString(mr["target_branch"]),
      mergeable: hasConflicts
        ? false
        : effectiveMergeState
          ? effectiveMergeState.toLowerCase() === "mergeable" ||
            effectiveMergeState.toLowerCase() === "can_be_merged"
          : null,
      mergeableState: effectiveMergeState,
      hasConflicts,
      htmlUrl:
        CodeHostText.readString(mr["web_url"]) ||
        `${data.api.webUrl}/-/merge_requests/${data.pullRequestNumber}`,
    };

    const liveCheck: {
      eligible: boolean;
      refusalCode?: CodeHostMergeRefusalCode | undefined;
      reason: string;
    } = this.evaluateLiveStatus({
      live: liveStatus,
      expectedHeadSha: data.expectedHeadSha,
    });

    if (!liveCheck.eligible) {
      return {
        merged: false,
        dryRun: data.dryRun,
        wouldMerge: false,
        provider: CodeRepositoryType.GitLab,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha || undefined,
        htmlUrl: liveStatus.htmlUrl,
        refusalCode: liveCheck.refusalCode,
        reason: liveCheck.reason,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    if (data.dryRun) {
      return {
        merged: false,
        dryRun: true,
        wouldMerge: true,
        provider: CodeRepositoryType.GitLab,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha,
        htmlUrl: liveStatus.htmlUrl,
        reason: `Dry run passed: ${liveCheck.reason}`,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    try {
      const mergeAnswer: CodeHostApiAnswer = await data.api.call(() => {
        return data.gitLab.getClient().request({
          method: "PUT",
          path: `${mrPath}/merge`,
          body: {
            sha: data.expectedHeadSha,
            squash: data.mergeMethod === "squash",
            should_remove_source_branch: data.deleteSourceBranch,
            ...(data.commitMessage
              ? data.mergeMethod === "squash"
                ? { squash_commit_message: data.commitMessage }
                : { merge_commit_message: data.commitMessage }
              : {}),
          },
        });
      });

      const mergedMr: JSONObject = asObject(mergeAnswer.json) || {};
      const mergeCommitSha: string =
        CodeHostText.readString(mergedMr["merge_commit_sha"]) ||
        CodeHostText.readString(mergedMr["squash_commit_sha"]) ||
        CodeHostText.readString(mergedMr["sha"]);

      return {
        merged: true,
        dryRun: false,
        wouldMerge: true,
        provider: CodeRepositoryType.GitLab,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha,
        ...(mergeCommitSha ? { mergeCommitSha } : {}),
        htmlUrl:
          CodeHostText.readString(mergedMr["web_url"]) || liveStatus.htmlUrl,
        reason: `Merged GitLab merge request !${data.pullRequestNumber} at locked SHA ${data.expectedHeadSha.slice(0, 12)}.`,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    } catch (error) {
      return this.mapCodeHostError({
        provider: CodeRepositoryType.GitLab,
        error,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha,
        htmlUrl: liveStatus.htmlUrl,
        liveStatus,
        dryRun: false,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      });
    }
  }

  private static async mergeOnForgejo(data: {
    api: CodeHostConnectionApi;
    forgejo: ForgejoApi;
    pullRequestNumber: number;
    expectedHeadSha: string;
    mergeMethod: CodeHostMergeMethod;
    deleteSourceBranch: boolean;
    commitTitle?: string | undefined;
    commitMessage?: string | undefined;
    dryRun: boolean;
    approvalTokenId?: string | undefined;
    policyAuditRecordId?: string | undefined;
  }): Promise<CodeHostMergeResult> {
    const repoPath: string = ForgejoApi.repositoryPath(
      data.api.owner,
      data.api.name,
    );
    const prPath: string = `${repoPath}/pulls/${data.pullRequestNumber}`;

    let getAnswer: CodeHostApiAnswer;

    try {
      getAnswer = await data.api.call(() => {
        return data.forgejo.getClient().getJson(prPath);
      });
    } catch (error) {
      return this.mapCodeHostError({
        provider: CodeRepositoryType.Forgejo,
        error,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        dryRun: data.dryRun,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      });
    }

    const pr: JSONObject = asObject(getAnswer.json) || {};
    const head: JSONObject = asObject(pr["head"]) || {};
    const base: JSONObject = asObject(pr["base"]) || {};
    const title: string = CodeHostText.readString(pr["title"]);
    const headRef: string = CodeHostText.readString(head["ref"]);
    const headRepoId: string = CodeHostText.readId(head["repo_id"]);
    const baseRepoId: string = CodeHostText.readId(base["repo_id"]);
    const isFromFork: boolean =
      Boolean(headRepoId && baseRepoId && headRepoId !== baseRepoId) ||
      !ForgejoApi.isBranchHead(headRef);
    const mergeableRaw: unknown = pr["mergeable"];
    const state: string = CodeHostText.readString(pr["state"]).toLowerCase();

    const liveStatus: CodeHostLivePullRequestStatus = {
      provider: CodeRepositoryType.Forgejo,
      pullRequestNumber: data.pullRequestNumber,
      isOpen: state === "open",
      isMerged: pr["merged"] === true,
      isDraft: pr["draft"] === true || ForgejoApi.isWorkInProgress(title),
      isFromFork,
      headSha: CodeHostText.readString(head["sha"]),
      baseRefName: CodeHostText.readString(base["ref"]),
      mergeable: typeof mergeableRaw === "boolean" ? mergeableRaw : null,
      mergeableState: null,
      hasConflicts: mergeableRaw === false,
      htmlUrl:
        CodeHostText.readString(pr["html_url"]) ||
        `${data.api.webUrl}/pulls/${data.pullRequestNumber}`,
    };

    const liveCheck: {
      eligible: boolean;
      refusalCode?: CodeHostMergeRefusalCode | undefined;
      reason: string;
    } = this.evaluateLiveStatus({
      live: liveStatus,
      expectedHeadSha: data.expectedHeadSha,
    });

    if (!liveCheck.eligible) {
      return {
        merged: false,
        dryRun: data.dryRun,
        wouldMerge: false,
        provider: CodeRepositoryType.Forgejo,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha || undefined,
        htmlUrl: liveStatus.htmlUrl,
        refusalCode: liveCheck.refusalCode,
        reason: liveCheck.reason,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    if (data.dryRun) {
      return {
        merged: false,
        dryRun: true,
        wouldMerge: true,
        provider: CodeRepositoryType.Forgejo,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha,
        htmlUrl: liveStatus.htmlUrl,
        reason: `Dry run passed: ${liveCheck.reason}`,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    try {
      /*
       * Forgejo / Gitea's POST /pulls/{index}/merge commonly returns HTTP 200
       * with an empty body (or HTTP 204), so use isText: true and safely parse
       * JSON if present.
       */
      const mergeAnswer: CodeHostApiAnswer = await data.api.call(() => {
        return data.forgejo.getClient().request({
          method: "POST",
          path: `${prPath}/merge`,
          body: {
            Do: data.mergeMethod,
            head_commit_id: data.expectedHeadSha,
            delete_branch_after_merge: data.deleteSourceBranch,
            ...(data.commitTitle ? { MergeTitleField: data.commitTitle } : {}),
            ...(data.commitMessage
              ? { MergeMessageField: data.commitMessage }
              : {}),
          },
          isText: true,
        });
      });

      let mergeCommitSha: string | undefined = undefined;

      if (mergeAnswer.text.trim()) {
        try {
          const parsed: JSONObject | null = asObject(
            JSON.parse(mergeAnswer.text),
          );
          const candidate: string =
            CodeHostText.readString(parsed?.["sha"]) ||
            CodeHostText.readString(parsed?.["merge_commit_sha"]);

          if (candidate) {
            mergeCommitSha = candidate;
          }
        } catch {
          // Non-JSON 200 merge body is normal on Forgejo/Gitea.
        }
      }

      return {
        merged: true,
        dryRun: false,
        wouldMerge: true,
        provider: CodeRepositoryType.Forgejo,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha,
        ...(mergeCommitSha ? { mergeCommitSha } : {}),
        htmlUrl: liveStatus.htmlUrl,
        reason: `Merged Forgejo pull request #${data.pullRequestNumber} at locked SHA ${data.expectedHeadSha.slice(0, 12)}.`,
        liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    } catch (error) {
      return this.mapCodeHostError({
        provider: CodeRepositoryType.Forgejo,
        error,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: liveStatus.headSha,
        htmlUrl: liveStatus.htmlUrl,
        liveStatus,
        dryRun: false,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      });
    }
  }

  private static mapCodeHostError(data: {
    provider: CodeRepositoryType;
    error: unknown;
    pullRequestNumber: number;
    expectedHeadSha: string;
    observedHeadSha?: string | undefined;
    htmlUrl?: string | undefined;
    liveStatus?: CodeHostLivePullRequestStatus | undefined;
    dryRun: boolean;
    approvalTokenId?: string | undefined;
    policyAuditRecordId?: string | undefined;
  }): CodeHostMergeResult {
    if (data.error instanceof CodeHostHttpError) {
      const msg: string = data.error.message || "Code host request failed.";
      let refusalCode: CodeHostMergeRefusalCode;

      if (data.error.kind === CodeHostHttpErrorKind.Conflict) {
        refusalCode = looksLikeHeadShaMismatchMessage(msg)
          ? CodeHostMergeRefusalCode.HeadShaMismatch
          : CodeHostMergeRefusalCode.MergeConflict;
      } else if (
        data.error.statusCode === 405 ||
        data.error.statusCode === 406
      ) {
        refusalCode = CodeHostMergeRefusalCode.PullRequestNotMergeable;
      } else if (data.error.kind === CodeHostHttpErrorKind.NotAllowed) {
        refusalCode = CodeHostMergeRefusalCode.HostNotReached;
      } else if (
        data.error.kind === CodeHostHttpErrorKind.Unavailable ||
        data.error.kind === CodeHostHttpErrorKind.RateLimited
      ) {
        refusalCode = CodeHostMergeRefusalCode.NetworkError;
      } else {
        refusalCode = CodeHostMergeRefusalCode.HostRejected;
      }

      logger.warn(
        `CodeHostMerger: ${data.provider} merge refused for PR #${data.pullRequestNumber} (${refusalCode}): ${msg}`,
      );

      return {
        merged: false,
        dryRun: data.dryRun,
        wouldMerge: false,
        provider: data.provider,
        pullRequestNumber: data.pullRequestNumber,
        expectedHeadSha: data.expectedHeadSha,
        observedHeadSha: data.observedHeadSha,
        htmlUrl: data.htmlUrl,
        refusalCode,
        reason: msg,
        liveStatus: data.liveStatus,
        approvalTokenId: data.approvalTokenId,
        policyAuditRecordId: data.policyAuditRecordId,
      };
    }

    const message: string =
      data.error instanceof Error ? data.error.message : String(data.error);

    return {
      merged: false,
      dryRun: data.dryRun,
      wouldMerge: false,
      provider: data.provider,
      pullRequestNumber: data.pullRequestNumber,
      expectedHeadSha: data.expectedHeadSha,
      observedHeadSha: data.observedHeadSha,
      htmlUrl: data.htmlUrl,
      refusalCode: CodeHostMergeRefusalCode.NetworkError,
      reason: `${data.provider} request failed: ${message}`,
      liveStatus: data.liveStatus,
      approvalTokenId: data.approvalTokenId,
      policyAuditRecordId: data.policyAuditRecordId,
    };
  }
}
