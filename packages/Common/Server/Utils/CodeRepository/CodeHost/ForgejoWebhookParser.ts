import * as crypto from "crypto";
import { JSONObject } from "../../../../Types/JSON";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import { GitHubCommandSurface } from "../../../../Types/CodeRepository/GitHubCommand";
import CodeHostText from "./CodeHostText";
import ForgejoApi from "./ForgejoApi";
import {
  CodeHostCommentAction,
  CodeHostCommentKind,
  CodeHostPullRequestAction,
  CodeHostWebhookActor,
  CodeHostWebhookEvent,
  CodeHostWebhookEventKind,
  CodeHostWebhookRepositoryRef,
  WebhookHeaders,
  getWebhookHeader,
  isCodeHostBotLogin,
} from "./CodeHostWebhookTypes";

/*
 * Parses and verifies incoming Forgejo and Gitea webhooks:
 *   - HMAC-SHA256 verification across `X-Forgejo-Signature`,
 *     `X-Gitea-Signature`, and `X-Hub-Signature-256` against exact raw body bytes
 *   - `issue_comment` (for both issues and pull requests via `is_pull` / `issue.pull_request`)
 *   - `pull_request` (opened, reopened, synchronized/synchronize, ready_for_review, closed, merged, review_requested)
 *
 * Pure parsing and verification only: no database or network I/O.
 */

export enum ForgejoWebhookEventName {
  IssueComment = "issue_comment",
  PullRequestComment = "pull_request_comment",
  PullRequest = "pull_request",
}

export interface ForgejoSignatureVerificationResult {
  valid: boolean;
  reason?:
    | "missing-raw-body"
    | "missing-secret"
    | "missing-signature"
    | "invalid-signature"
    | undefined;
}

const HEX_SHA256_REGEX: RegExp = /^[0-9a-f]{64}$/i;
const SHA256_PREFIX: string = "sha256=";

function asObject(value: unknown): JSONObject | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  return value as JSONObject;
}

function readPositiveInteger(value: unknown): number | null {
  const num: number = Number(value);

  return Number.isSafeInteger(num) && num > 0 ? num : null;
}

function readActor(user: JSONObject | undefined): CodeHostWebhookActor | null {
  if (!user) {
    return null;
  }

  const login: string =
    CodeHostText.readString(user["login"]) ||
    CodeHostText.readString(user["username"]);

  if (!login) {
    return null;
  }

  const id: string = CodeHostText.readId(user["id"]);
  const userType: string = CodeHostText.readString(user["type"]).toLowerCase();
  const isBot: boolean =
    userType === "bot" || user["is_bot"] === true || isCodeHostBotLogin(login);

  return {
    ...(id ? { id } : {}),
    login,
    isBot,
  };
}

export default class ForgejoWebhookParser {
  public static readonly FORGEJO_SIGNATURE_HEADER: string =
    "x-forgejo-signature";
  public static readonly GITEA_SIGNATURE_HEADER: string = "x-gitea-signature";
  public static readonly HUB_SIGNATURE_256_HEADER: string =
    "x-hub-signature-256";

  public static readonly EVENT_HEADERS: ReadonlyArray<string> = [
    "x-forgejo-event",
    "x-gitea-event",
    "x-github-event",
  ];

  public static readonly DELIVERY_HEADERS: ReadonlyArray<string> = [
    "x-forgejo-delivery",
    "x-gitea-delivery",
    "x-github-delivery",
  ];

  public static computeSignatureHex(rawBody: string, secret: string): string {
    return crypto
      .createHmac("sha256", secret)
      .update(rawBody, "utf8")
      .digest("hex");
  }

  /*
   * Timing-safe verification of a single HMAC-SHA256 signature value against
   * the exact raw request body bytes.
   *
   * Forgejo's `X-Forgejo-Signature` and Gitea's `X-Gitea-Signature` send the
   * raw 64-character hex digest without a prefix (and this accepts an optional
   * `sha256=` prefix there too). `X-Hub-Signature-256` strictly requires the
   * `sha256=` prefix (`requireSha256Prefix: true`).
   */
  public static verifyHmacSignature(data: {
    rawBody: string | undefined;
    secret: string | undefined;
    signature: string | undefined;
    requireSha256Prefix?: boolean | undefined;
  }): boolean {
    if (
      !data.rawBody ||
      !data.secret ||
      data.secret.trim().length === 0 ||
      !data.signature
    ) {
      return false;
    }

    const trimmed: string = data.signature.trim();
    let hex: string = trimmed;

    if (trimmed.toLowerCase().startsWith(SHA256_PREFIX)) {
      hex = trimmed.substring(SHA256_PREFIX.length);
    } else if (data.requireSha256Prefix) {
      return false;
    }

    if (!HEX_SHA256_REGEX.test(hex)) {
      return false;
    }

    const expectedHex: string = ForgejoWebhookParser.computeSignatureHex(
      data.rawBody,
      data.secret,
    );
    const expectedBuf: Buffer = Buffer.from(expectedHex, "hex");
    const receivedBuf: Buffer = Buffer.from(hex, "hex");

    if (expectedBuf.length !== receivedBuf.length) {
      return false;
    }

    return crypto.timingSafeEqual(
      expectedBuf as Uint8Array,
      receivedBuf as Uint8Array,
    );
  }

  /*
   * Verifies every present HMAC-SHA256 signature header among
   * `X-Forgejo-Signature`, `X-Gitea-Signature`, and `X-Hub-Signature-256`.
   *
   * Fails closed when rawBody is missing, the repository secret is unset, or
   * no signature header is present. Requiring every present header to verify
   * ensures a tampered primary header cannot be bypassed by an untouched
   * fallback header.
   */
  public static verifyHeaders(data: {
    rawBody: string | undefined;
    secret: string | undefined;
    headers: WebhookHeaders | undefined;
  }): ForgejoSignatureVerificationResult {
    const candidates: Array<{
      value: string | undefined;
      requireSha256Prefix: boolean;
    }> = [
      {
        value: getWebhookHeader(
          data.headers,
          ForgejoWebhookParser.FORGEJO_SIGNATURE_HEADER,
        ),
        requireSha256Prefix: false,
      },
      {
        value: getWebhookHeader(
          data.headers,
          ForgejoWebhookParser.GITEA_SIGNATURE_HEADER,
        ),
        requireSha256Prefix: false,
      },
      {
        value: getWebhookHeader(
          data.headers,
          ForgejoWebhookParser.HUB_SIGNATURE_256_HEADER,
        ),
        requireSha256Prefix: true,
      },
    ].filter(
      (entry: {
        value: string | undefined;
        requireSha256Prefix: boolean;
      }): boolean => {
        return entry.value !== undefined && entry.value.trim().length > 0;
      },
    );

    if (candidates.length === 0) {
      return { valid: false, reason: "missing-signature" };
    }

    if (!data.rawBody) {
      return { valid: false, reason: "missing-raw-body" };
    }

    if (!data.secret || data.secret.trim().length === 0) {
      return { valid: false, reason: "missing-secret" };
    }

    for (const candidate of candidates) {
      const ok: boolean = ForgejoWebhookParser.verifyHmacSignature({
        rawBody: data.rawBody,
        secret: data.secret,
        signature: candidate.value,
        requireSha256Prefix: candidate.requireSha256Prefix,
      });

      if (!ok) {
        return { valid: false, reason: "invalid-signature" };
      }
    }

    return { valid: true };
  }

  public static hasAnySignatureHeader(
    headers: WebhookHeaders | undefined,
  ): boolean {
    return Boolean(
      getWebhookHeader(
        headers,
        ForgejoWebhookParser.FORGEJO_SIGNATURE_HEADER,
      )?.trim() ||
        getWebhookHeader(
          headers,
          ForgejoWebhookParser.GITEA_SIGNATURE_HEADER,
        )?.trim() ||
        getWebhookHeader(
          headers,
          ForgejoWebhookParser.HUB_SIGNATURE_256_HEADER,
        )?.trim(),
    );
  }

  public static extractEventName(headers: WebhookHeaders | undefined): string {
    for (const headerName of ForgejoWebhookParser.EVENT_HEADERS) {
      const value: string | undefined = getWebhookHeader(
        headers,
        headerName,
      )?.trim();

      if (value) {
        return value;
      }
    }

    return "";
  }

  public static extractDeliveryId(
    headers: WebhookHeaders | undefined,
  ): string | undefined {
    for (const headerName of ForgejoWebhookParser.DELIVERY_HEADERS) {
      const value: string | undefined = getWebhookHeader(
        headers,
        headerName,
      )?.trim();

      if (value) {
        return value;
      }
    }

    return undefined;
  }

  public static detectHostLabel(
    headers?: WebhookHeaders | undefined,
    fallback?: string | undefined,
  ): "Forgejo" | "Gitea" {
    if (
      getWebhookHeader(headers, "x-forgejo-event") ||
      getWebhookHeader(headers, "x-forgejo-signature") ||
      getWebhookHeader(headers, "x-forgejo-delivery")
    ) {
      return "Forgejo";
    }

    if (
      getWebhookHeader(headers, "x-gitea-event") ||
      getWebhookHeader(headers, "x-gitea-signature") ||
      getWebhookHeader(headers, "x-gitea-delivery")
    ) {
      return "Gitea";
    }

    return fallback?.toLowerCase() === "gitea" ? "Gitea" : "Forgejo";
  }

  public static extractRepository(
    payload: JSONObject,
  ): CodeHostWebhookRepositoryRef | null {
    const repo: JSONObject | undefined = asObject(payload["repository"]);

    if (!repo) {
      return null;
    }

    const externalId: string = CodeHostText.readId(repo["id"]);
    const webUrl: string = CodeHostText.readString(repo["html_url"]);
    const fullName: string = CodeHostText.readString(repo["full_name"]);

    let organizationName: string = "";
    let repositoryName: string = "";

    if (fullName) {
      const slashIndex: number = fullName.indexOf("/");

      if (slashIndex > 0 && slashIndex < fullName.length - 1) {
        organizationName = fullName.substring(0, slashIndex);
        repositoryName = fullName.substring(slashIndex + 1);
      }
    }

    if (!organizationName || !repositoryName) {
      const owner: JSONObject | undefined = asObject(repo["owner"]);
      organizationName =
        CodeHostText.readString(owner?.["login"]) ||
        CodeHostText.readString(owner?.["username"]);
      repositoryName = CodeHostText.readString(repo["name"]);
    }

    if (!organizationName || !repositoryName) {
      return null;
    }

    return {
      ...(externalId ? { externalId } : {}),
      organizationName,
      repositoryName,
      ...(webUrl ? { webUrl } : {}),
    };
  }

  public static parse(data: {
    headers?: WebhookHeaders | undefined;
    event?: string | undefined;
    deliveryId?: string | undefined;
    hostLabel?: "Forgejo" | "Gitea" | undefined;
    payload: JSONObject;
  }): CodeHostWebhookEvent {
    const hostLabel: "Forgejo" | "Gitea" =
      data.hostLabel || ForgejoWebhookParser.detectHostLabel(data.headers);
    const rawEvent: string =
      data.event?.trim() || ForgejoWebhookParser.extractEventName(data.headers);
    const deliveryId: string | undefined =
      data.deliveryId?.trim() ||
      ForgejoWebhookParser.extractDeliveryId(data.headers);
    const repository: CodeHostWebhookRepositoryRef | null =
      ForgejoWebhookParser.extractRepository(data.payload);

    const normalizedEvent: string = rawEvent.toLowerCase();

    if (
      normalizedEvent === ForgejoWebhookEventName.IssueComment ||
      normalizedEvent === ForgejoWebhookEventName.PullRequestComment
    ) {
      return ForgejoWebhookParser.parseIssueComment({
        payload: data.payload,
        repository,
        deliveryId,
        rawEvent,
        hostLabel,
        forcePullRequest:
          normalizedEvent === ForgejoWebhookEventName.PullRequestComment,
      });
    }

    if (normalizedEvent === ForgejoWebhookEventName.PullRequest) {
      return ForgejoWebhookParser.parsePullRequest({
        payload: data.payload,
        repository,
        deliveryId,
        rawEvent,
        hostLabel,
      });
    }

    return {
      kind: CodeHostWebhookEventKind.Unsupported,
      provider: CodeRepositoryType.Forgejo,
      hostLabel,
      ...(deliveryId ? { deliveryId } : {}),
      ...(repository ? { repository } : {}),
      rawEvent,
      reason: "event-not-interactive",
    };
  }

  private static parseIssueComment(data: {
    payload: JSONObject;
    repository: CodeHostWebhookRepositoryRef | null;
    deliveryId: string | undefined;
    rawEvent: string;
    hostLabel: "Forgejo" | "Gitea";
    forcePullRequest: boolean;
  }): CodeHostWebhookEvent {
    const unsupported: (reason: string) => CodeHostWebhookEvent = (
      reason: string,
    ): CodeHostWebhookEvent => {
      return {
        kind: CodeHostWebhookEventKind.Unsupported,
        provider: CodeRepositoryType.Forgejo,
        hostLabel: data.hostLabel,
        ...(data.deliveryId ? { deliveryId: data.deliveryId } : {}),
        ...(data.repository ? { repository: data.repository } : {}),
        rawEvent: data.rawEvent,
        reason,
      };
    };

    if (!data.repository) {
      return unsupported("missing-repository");
    }

    const comment: JSONObject | undefined = asObject(data.payload["comment"]);

    if (!comment) {
      return unsupported("missing-comment");
    }

    const sender: CodeHostWebhookActor | null =
      readActor(asObject(data.payload["sender"])) ||
      readActor(asObject(comment["user"]));

    if (!sender) {
      return unsupported("missing-sender");
    }

    const issue: JSONObject | undefined = asObject(data.payload["issue"]);
    const pullRequest: JSONObject | undefined = asObject(
      data.payload["pull_request"],
    );
    const container: JSONObject | undefined = issue || pullRequest;
    const conversationNumber: number | null = readPositiveInteger(
      container?.["number"],
    );

    if (conversationNumber === null) {
      return unsupported("no-conversation-number");
    }

    const isPullRequest: boolean =
      data.forcePullRequest ||
      data.payload["is_pull"] === true ||
      Boolean(pullRequest) ||
      Boolean(issue?.["pull_request"]);

    const rawAction: string = CodeHostText.readString(
      data.payload["action"],
    ).toLowerCase();

    let action: CodeHostCommentAction;

    if (rawAction === "created") {
      action = "created";
    } else if (rawAction === "edited") {
      action = "edited";
    } else if (rawAction === "deleted") {
      action = "deleted";
    } else {
      action = "other";
    }

    const body: string = CodeHostText.readString(comment["body"]);
    const commentId: number | null = readPositiveInteger(comment["id"]);

    let bodyBeforeEdit: string | undefined = undefined;

    if (action === "edited") {
      const changes: JSONObject | undefined = asObject(data.payload["changes"]);
      const bodyChange: JSONObject | undefined = asObject(changes?.["body"]);
      const previous: unknown = bodyChange?.["from"];

      if (typeof previous === "string") {
        bodyBeforeEdit = previous;
      }
    }

    const conversationUrl: string =
      CodeHostText.readString(container?.["html_url"]) ||
      CodeHostText.readString(comment["html_url"]);
    const conversationTitle: string = CodeHostText.readString(
      container?.["title"],
    );

    return {
      kind: CodeHostWebhookEventKind.Comment,
      provider: CodeRepositoryType.Forgejo,
      hostLabel: data.hostLabel,
      ...(data.deliveryId ? { deliveryId: data.deliveryId } : {}),
      repository: data.repository,
      sender,
      action,
      surface: isPullRequest
        ? GitHubCommandSurface.PullRequest
        : GitHubCommandSurface.Issue,
      commentKind: isPullRequest
        ? CodeHostCommentKind.PullRequestComment
        : CodeHostCommentKind.IssueComment,
      conversationNumber,
      ...(conversationUrl ? { conversationUrl } : {}),
      ...(conversationTitle ? { conversationTitle } : {}),
      ...(commentId !== null ? { commentId } : {}),
      body,
      ...(bodyBeforeEdit !== undefined ? { bodyBeforeEdit } : {}),
    };
  }

  private static parsePullRequest(data: {
    payload: JSONObject;
    repository: CodeHostWebhookRepositoryRef | null;
    deliveryId: string | undefined;
    rawEvent: string;
    hostLabel: "Forgejo" | "Gitea";
  }): CodeHostWebhookEvent {
    const unsupported: (reason: string) => CodeHostWebhookEvent = (
      reason: string,
    ): CodeHostWebhookEvent => {
      return {
        kind: CodeHostWebhookEventKind.Unsupported,
        provider: CodeRepositoryType.Forgejo,
        hostLabel: data.hostLabel,
        ...(data.deliveryId ? { deliveryId: data.deliveryId } : {}),
        ...(data.repository ? { repository: data.repository } : {}),
        rawEvent: data.rawEvent,
        reason,
      };
    };

    if (!data.repository) {
      return unsupported("missing-repository");
    }

    const pullRequest: JSONObject | undefined = asObject(
      data.payload["pull_request"],
    );

    if (!pullRequest) {
      return unsupported("missing-pull-request");
    }

    const pullRequestNumber: number | null =
      readPositiveInteger(pullRequest["number"]) ??
      readPositiveInteger(data.payload["number"]);

    if (pullRequestNumber === null) {
      return unsupported("no-pull-request-number");
    }

    const author: CodeHostWebhookActor = readActor(
      asObject(pullRequest["user"]),
    ) || { login: "", isBot: false };
    const sender: CodeHostWebhookActor =
      readActor(asObject(data.payload["sender"])) || author;

    const rawAction: string = CodeHostText.readString(
      data.payload["action"],
    ).toLowerCase();
    const isMerged: boolean = pullRequest["merged"] === true;

    let action: CodeHostPullRequestAction;

    switch (rawAction) {
      case "opened":
        action = "opened";
        break;
      case "reopened":
        action = "reopened";
        break;
      case "synchronized":
      case "synchronize":
        action = "synchronize";
        break;
      case "ready_for_review":
        action = "ready_for_review";
        break;
      case "closed":
        action = isMerged ? "merged" : "closed";
        break;
      case "review_requested":
        action = "review_requested";
        break;
      default:
        action = "other";
        break;
    }

    const head: JSONObject | undefined = asObject(pullRequest["head"]);
    const base: JSONObject | undefined = asObject(pullRequest["base"]);
    const headRepo: JSONObject | undefined = asObject(head?.["repo"]);
    const baseRepo: JSONObject | undefined = asObject(base?.["repo"]);
    const headRepoId: string = CodeHostText.readId(headRepo?.["id"]);
    const baseRepoId: string = CodeHostText.readId(baseRepo?.["id"]);
    const headRefName: string = CodeHostText.readString(head?.["ref"]);
    const baseRefName: string = CodeHostText.readString(base?.["ref"]);
    const headSha: string = CodeHostText.readString(head?.["sha"]);

    const isFromFork: boolean =
      !headRepoId ||
      !baseRepoId ||
      headRepoId !== baseRepoId ||
      !ForgejoApi.isBranchHead(headRefName);

    const title: string = CodeHostText.readString(pullRequest["title"]);
    const state: string = CodeHostText.readString(
      pullRequest["state"],
    ).toLowerCase();
    const isOpen: boolean =
      state === "open" && !isMerged && action !== "closed";
    const isDraft: boolean =
      pullRequest["draft"] === true || ForgejoApi.isWorkInProgress(title);

    const mergeCommitShaRaw: string = CodeHostText.readString(
      pullRequest["merge_commit_sha"],
    );
    const mergeCommitSha: string | undefined =
      isMerged && CodeHostText.isCommitSha(mergeCommitShaRaw)
        ? mergeCommitShaRaw
        : undefined;

    const mergedAtRaw: string = CodeHostText.readString(
      pullRequest["merged_at"],
    );
    const mergedAt: Date | undefined =
      isMerged && mergedAtRaw && !isNaN(Date.parse(mergedAtRaw))
        ? new Date(mergedAtRaw)
        : undefined;

    const requestedReviewer: JSONObject | undefined = asObject(
      data.payload["requested_reviewer"],
    );
    const requestedReviewerLogin: string =
      CodeHostText.readString(requestedReviewer?.["login"]) ||
      CodeHostText.readString(requestedReviewer?.["username"]);

    const htmlUrl: string = CodeHostText.readString(pullRequest["html_url"]);

    return {
      kind: CodeHostWebhookEventKind.PullRequest,
      provider: CodeRepositoryType.Forgejo,
      hostLabel: data.hostLabel,
      ...(data.deliveryId ? { deliveryId: data.deliveryId } : {}),
      repository: data.repository,
      sender,
      author,
      action,
      pullRequestNumber,
      title,
      ...(htmlUrl ? { htmlUrl } : {}),
      isOpen,
      isMerged,
      isDraft,
      isFromFork,
      headSha,
      headRefName,
      baseRefName,
      ...(mergeCommitSha ? { mergeCommitSha } : {}),
      ...(mergedAt ? { mergedAt } : {}),
      ...(requestedReviewerLogin ? { requestedReviewerLogin } : {}),
    };
  }
}
