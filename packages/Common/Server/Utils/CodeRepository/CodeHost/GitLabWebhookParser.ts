import * as crypto from "crypto";
import { JSONObject } from "../../../../Types/JSON";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import { GitHubCommandSurface } from "../../../../Types/CodeRepository/GitHubCommand";
import CodeHostText from "./CodeHostText";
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
 * Parses and verifies incoming GitLab webhooks:
 *   - Secret verification via timing-safe comparison of `X-Gitlab-Token`
 *   - `Note Hook` (issue and merge request comments, including diff notes)
 *   - `Merge Request Hook` (opened, reopened, pushed/synchronize, ready for review, closed, merged)
 *   - `Pipeline Hook` (CI completion on merge request and branch pipelines)
 *
 * Pure parsing and verification only: no database or network I/O.
 */

export enum GitLabWebhookEventName {
  NoteHook = "Note Hook",
  MergeRequestHook = "Merge Request Hook",
  PipelineHook = "Pipeline Hook",
}

const DRAFT_TITLE_PREFIXES: ReadonlyArray<string> = [
  "draft:",
  "[draft]",
  "(draft)",
  "wip:",
  "[wip]",
  "(wip)",
];

const GITLAB_SYSTEM_BOT_LOGINS: ReadonlySet<string> = new Set([
  "ghost",
  "support-bot",
  "alert-bot",
  "gitlab-bot",
]);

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

function isDraftTitle(title: string): boolean {
  const trimmed: string = (title || "").trimStart().toLowerCase();

  return DRAFT_TITLE_PREFIXES.some((prefix: string): boolean => {
    return trimmed.startsWith(prefix);
  });
}

function isGitLabBotActor(
  login: string,
  userObj: JSONObject | undefined,
): boolean {
  if (userObj?.["bot"] === true) {
    return true;
  }

  const normalized: string = (login || "").trim().toLowerCase();

  if (!normalized) {
    return false;
  }

  return (
    GITLAB_SYSTEM_BOT_LOGINS.has(normalized) || isCodeHostBotLogin(normalized)
  );
}

export default class GitLabWebhookParser {
  public static readonly TOKEN_HEADER: string = "x-gitlab-token";
  public static readonly EVENT_HEADER: string = "x-gitlab-event";
  public static readonly DELIVERY_HEADER: string = "x-gitlab-event-uuid";

  /*
   * Timing-safe verification of GitLab's `X-Gitlab-Token` header against the
   * repository's configured secret token.
   *
   * Fails closed whenever either the stored secret or the received token is
   * empty. Compares SHA-256 digests with crypto.timingSafeEqual so different
   * token lengths never throw and never leak the secret's length over timing.
   */
  public static verifySecretToken(data: {
    token: string | undefined;
    secret: string | undefined;
  }): boolean {
    if (!data.secret || !data.token) {
      return false;
    }

    if (data.secret.trim().length === 0) {
      return false;
    }

    const expectedDigest: Buffer = crypto
      .createHash("sha256")
      .update(data.secret, "utf8")
      .digest();
    const receivedDigest: Buffer = crypto
      .createHash("sha256")
      .update(data.token, "utf8")
      .digest();

    return crypto.timingSafeEqual(
      expectedDigest as Uint8Array,
      receivedDigest as Uint8Array,
    );
  }

  public static extractToken(
    headers: WebhookHeaders | undefined,
  ): string | undefined {
    return getWebhookHeader(headers, GitLabWebhookParser.TOKEN_HEADER);
  }

  public static extractDeliveryId(
    headers: WebhookHeaders | undefined,
  ): string | undefined {
    const raw: string | undefined = getWebhookHeader(
      headers,
      GitLabWebhookParser.DELIVERY_HEADER,
    );

    return raw?.trim() || undefined;
  }

  public static extractEventName(
    headers: WebhookHeaders | undefined,
    payload?: JSONObject | undefined,
  ): string {
    const headerEvent: string | undefined = getWebhookHeader(
      headers,
      GitLabWebhookParser.EVENT_HEADER,
    )?.trim();

    if (headerEvent) {
      return headerEvent;
    }

    const objectKind: string = CodeHostText.readString(
      payload?.["object_kind"],
    ).toLowerCase();

    switch (objectKind) {
      case "note":
        return GitLabWebhookEventName.NoteHook;
      case "merge_request":
        return GitLabWebhookEventName.MergeRequestHook;
      case "pipeline":
        return GitLabWebhookEventName.PipelineHook;
      default:
        return objectKind;
    }
  }

  /*
   * Extracts the GitLab project identity from a webhook payload.
   *
   * Splits `path_with_namespace` on the LAST slash because GitLab supports
   * arbitrarily nested groups (e.g. "acme/platform/backend/checkout-api").
   */
  public static extractRepository(
    payload: JSONObject,
  ): CodeHostWebhookRepositoryRef | null {
    const project: JSONObject | undefined = asObject(payload["project"]);

    if (!project) {
      return null;
    }

    const externalId: string = CodeHostText.readId(project["id"]);
    const webUrl: string = CodeHostText.readString(project["web_url"]);
    const pathWithNamespace: string = CodeHostText.readString(
      project["path_with_namespace"],
    );

    let organizationName: string = "";
    let repositoryName: string = "";

    if (pathWithNamespace) {
      const lastSlash: number = pathWithNamespace.lastIndexOf("/");

      if (lastSlash > 0 && lastSlash < pathWithNamespace.length - 1) {
        organizationName = pathWithNamespace.substring(0, lastSlash);
        repositoryName = pathWithNamespace.substring(lastSlash + 1);
      }
    }

    if (!organizationName || !repositoryName) {
      const namespace: string = CodeHostText.readString(project["namespace"]);
      const name: string = CodeHostText.readString(project["name"]);

      if (namespace && name) {
        organizationName = namespace;
        repositoryName = name;
      }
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

  public static extractUser(payload: JSONObject): CodeHostWebhookActor | null {
    const user: JSONObject | undefined = asObject(payload["user"]);

    if (!user) {
      return null;
    }

    const login: string = CodeHostText.readString(user["username"]);

    if (!login) {
      return null;
    }

    const id: string = CodeHostText.readId(user["id"]);

    return {
      ...(id ? { id } : {}),
      login,
      isBot: isGitLabBotActor(login, user),
    };
  }

  public static parse(data: {
    headers?: WebhookHeaders | undefined;
    event?: string | undefined;
    deliveryId?: string | undefined;
    payload: JSONObject;
  }): CodeHostWebhookEvent {
    const rawEvent: string =
      data.event?.trim() ||
      GitLabWebhookParser.extractEventName(data.headers, data.payload);
    const deliveryId: string | undefined =
      data.deliveryId?.trim() ||
      GitLabWebhookParser.extractDeliveryId(data.headers);
    const repository: CodeHostWebhookRepositoryRef | null =
      GitLabWebhookParser.extractRepository(data.payload);

    const unsupported: (reason: string) => CodeHostWebhookEvent = (
      reason: string,
    ): CodeHostWebhookEvent => {
      return {
        kind: CodeHostWebhookEventKind.Unsupported,
        provider: CodeRepositoryType.GitLab,
        hostLabel: "GitLab",
        ...(deliveryId ? { deliveryId } : {}),
        ...(repository ? { repository } : {}),
        rawEvent,
        reason,
      };
    };

    const normalizedEvent: string = rawEvent.toLowerCase();

    if (
      normalizedEvent === GitLabWebhookEventName.NoteHook.toLowerCase() ||
      normalizedEvent === "note"
    ) {
      return GitLabWebhookParser.parseNoteHook({
        payload: data.payload,
        repository,
        deliveryId,
        rawEvent,
      });
    }

    if (
      normalizedEvent ===
        GitLabWebhookEventName.MergeRequestHook.toLowerCase() ||
      normalizedEvent === "merge_request"
    ) {
      return GitLabWebhookParser.parseMergeRequestHook({
        payload: data.payload,
        repository,
        deliveryId,
        rawEvent,
      });
    }

    if (
      normalizedEvent === GitLabWebhookEventName.PipelineHook.toLowerCase() ||
      normalizedEvent === "pipeline"
    ) {
      return GitLabWebhookParser.parsePipelineHook({
        payload: data.payload,
        repository,
        deliveryId,
        rawEvent,
      });
    }

    return unsupported("event-not-interactive");
  }

  private static parseNoteHook(data: {
    payload: JSONObject;
    repository: CodeHostWebhookRepositoryRef | null;
    deliveryId: string | undefined;
    rawEvent: string;
  }): CodeHostWebhookEvent {
    const unsupported: (reason: string) => CodeHostWebhookEvent = (
      reason: string,
    ): CodeHostWebhookEvent => {
      return {
        kind: CodeHostWebhookEventKind.Unsupported,
        provider: CodeRepositoryType.GitLab,
        hostLabel: "GitLab",
        ...(data.deliveryId ? { deliveryId: data.deliveryId } : {}),
        ...(data.repository ? { repository: data.repository } : {}),
        rawEvent: data.rawEvent,
        reason,
      };
    };

    if (!data.repository) {
      return unsupported("missing-repository");
    }

    const eventType: string = CodeHostText.readString(
      data.payload["event_type"],
    ).toLowerCase();

    if (eventType === "confidential_note") {
      return unsupported("confidential-note-not-supported");
    }

    const sender: CodeHostWebhookActor | null = GitLabWebhookParser.extractUser(
      data.payload,
    );

    if (!sender) {
      return unsupported("missing-sender");
    }

    const attrs: JSONObject | undefined = asObject(
      data.payload["object_attributes"],
    );

    if (!attrs) {
      return unsupported("missing-note-attributes");
    }

    const noteableType: string = CodeHostText.readString(
      attrs["noteable_type"],
    );

    let surface: GitHubCommandSurface;
    let conversationNumber: number | null = null;
    let conversationUrl: string | undefined = undefined;
    let conversationTitle: string | undefined = undefined;

    if (noteableType === "MergeRequest") {
      surface = GitHubCommandSurface.PullRequest;
      const mergeRequest: JSONObject | undefined = asObject(
        data.payload["merge_request"],
      );
      conversationNumber = readPositiveInteger(mergeRequest?.["iid"]);
      conversationUrl =
        CodeHostText.readString(mergeRequest?.["url"]) || undefined;
      conversationTitle =
        CodeHostText.readString(mergeRequest?.["title"]) || undefined;
    } else if (noteableType === "Issue") {
      surface = GitHubCommandSurface.Issue;
      const issue: JSONObject | undefined = asObject(data.payload["issue"]);
      conversationNumber = readPositiveInteger(issue?.["iid"]);
      conversationUrl = CodeHostText.readString(issue?.["url"]) || undefined;
      conversationTitle =
        CodeHostText.readString(issue?.["title"]) || undefined;
    } else {
      return unsupported("noteable-type-not-supported");
    }

    if (conversationNumber === null) {
      return unsupported("no-conversation-number");
    }

    const rawAction: string = CodeHostText.readString(
      attrs["action"],
    ).toLowerCase();

    let action: CodeHostCommentAction;

    if (!rawAction || rawAction === "create") {
      action = "created";
    } else if (rawAction === "update") {
      action = "edited";
    } else if (rawAction === "delete") {
      action = "deleted";
    } else {
      action = "other";
    }

    const body: string =
      CodeHostText.readString(attrs["note"]) ||
      CodeHostText.readString(attrs["description"]);
    const commentId: number | null = readPositiveInteger(attrs["id"]);
    const noteType: string = CodeHostText.readString(attrs["type"]);
    const commentKind: CodeHostCommentKind =
      noteType === "DiffNote"
        ? CodeHostCommentKind.DiffComment
        : surface === GitHubCommandSurface.PullRequest
          ? CodeHostCommentKind.PullRequestComment
          : CodeHostCommentKind.IssueComment;

    let bodyBeforeEdit: string | undefined = undefined;

    if (action === "edited") {
      const changes: JSONObject | undefined = asObject(data.payload["changes"]);
      const noteChange: JSONObject | undefined = asObject(changes?.["note"]);
      const previous: unknown = noteChange?.["previous"];

      if (typeof previous === "string") {
        bodyBeforeEdit = previous;
      }
    }

    return {
      kind: CodeHostWebhookEventKind.Comment,
      provider: CodeRepositoryType.GitLab,
      hostLabel: "GitLab",
      ...(data.deliveryId ? { deliveryId: data.deliveryId } : {}),
      repository: data.repository,
      sender,
      action,
      surface,
      commentKind,
      conversationNumber,
      ...(conversationUrl ? { conversationUrl } : {}),
      ...(conversationTitle ? { conversationTitle } : {}),
      ...(commentId !== null ? { commentId } : {}),
      body,
      ...(bodyBeforeEdit !== undefined ? { bodyBeforeEdit } : {}),
      isSystemNote: attrs["system"] === true,
    };
  }

  private static parseMergeRequestHook(data: {
    payload: JSONObject;
    repository: CodeHostWebhookRepositoryRef | null;
    deliveryId: string | undefined;
    rawEvent: string;
  }): CodeHostWebhookEvent {
    const unsupported: (reason: string) => CodeHostWebhookEvent = (
      reason: string,
    ): CodeHostWebhookEvent => {
      return {
        kind: CodeHostWebhookEventKind.Unsupported,
        provider: CodeRepositoryType.GitLab,
        hostLabel: "GitLab",
        ...(data.deliveryId ? { deliveryId: data.deliveryId } : {}),
        ...(data.repository ? { repository: data.repository } : {}),
        rawEvent: data.rawEvent,
        reason,
      };
    };

    if (!data.repository) {
      return unsupported("missing-repository");
    }

    const attrs: JSONObject | undefined = asObject(
      data.payload["object_attributes"],
    );

    if (!attrs) {
      return unsupported("missing-merge-request-attributes");
    }

    const pullRequestNumber: number | null = readPositiveInteger(attrs["iid"]);

    if (pullRequestNumber === null) {
      return unsupported("no-pull-request-number");
    }

    const sender: CodeHostWebhookActor = GitLabWebhookParser.extractUser(
      data.payload,
    ) || { login: "", isBot: false };

    const title: string = CodeHostText.readString(attrs["title"]);
    const rawAction: string = CodeHostText.readString(
      attrs["action"],
    ).toLowerCase();
    const state: string = CodeHostText.readString(attrs["state"]).toLowerCase();
    const isDraft: boolean =
      attrs["draft"] === true ||
      attrs["work_in_progress"] === true ||
      isDraftTitle(title);

    const action: CodeHostPullRequestAction =
      GitLabWebhookParser.classifyMergeRequestAction({
        rawAction,
        attrs,
        changes: asObject(data.payload["changes"]),
        isDraft,
      });

    const sourceProjectId: string = CodeHostText.readId(
      attrs["source_project_id"],
    );
    const targetProjectId: string = CodeHostText.readId(
      attrs["target_project_id"],
    );
    const isFromFork: boolean =
      !sourceProjectId ||
      !targetProjectId ||
      sourceProjectId !== targetProjectId;

    const lastCommit: JSONObject | undefined = asObject(attrs["last_commit"]);
    const headSha: string =
      CodeHostText.readString(lastCommit?.["id"]) ||
      CodeHostText.readString(attrs["sha"]);

    const isMerged: boolean = state === "merged" || action === "merged";
    const isOpen: boolean =
      (state === "opened" || state === "locked") &&
      action !== "closed" &&
      !isMerged;

    const mergeCandidates: Array<string> = [
      CodeHostText.readString(attrs["merge_commit_sha"]),
      CodeHostText.readString(attrs["squash_commit_sha"]),
      headSha,
    ];
    const mergeCommitSha: string | undefined = isMerged
      ? mergeCandidates.find((sha: string): boolean => {
          return CodeHostText.isCommitSha(sha);
        })
      : undefined;

    const mergedAtRaw: string = CodeHostText.readString(attrs["merged_at"]);
    const mergedAt: Date | undefined =
      isMerged && mergedAtRaw && !isNaN(Date.parse(mergedAtRaw))
        ? new Date(mergedAtRaw)
        : undefined;

    const authorId: string = CodeHostText.readId(attrs["author_id"]);
    const authorObj: JSONObject | undefined = asObject(attrs["author"]);
    const authorLogin: string =
      CodeHostText.readString(authorObj?.["username"]) ||
      (authorId && sender.id && authorId === sender.id ? sender.login : "");

    const author: CodeHostWebhookActor = {
      ...(authorId ? { id: authorId } : {}),
      login: authorLogin,
      isBot: isGitLabBotActor(authorLogin, authorObj),
    };

    const htmlUrl: string = CodeHostText.readString(attrs["url"]);

    return {
      kind: CodeHostWebhookEventKind.PullRequest,
      provider: CodeRepositoryType.GitLab,
      hostLabel: "GitLab",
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
      headRefName: CodeHostText.readString(attrs["source_branch"]),
      baseRefName: CodeHostText.readString(attrs["target_branch"]),
      ...(mergeCommitSha ? { mergeCommitSha } : {}),
      ...(mergedAt ? { mergedAt } : {}),
    };
  }

  private static classifyMergeRequestAction(data: {
    rawAction: string;
    attrs: JSONObject;
    changes: JSONObject | undefined;
    isDraft: boolean;
  }): CodeHostPullRequestAction {
    switch (data.rawAction) {
      case "open":
        return "opened";
      case "reopen":
        return "reopened";
      case "close":
        return "closed";
      case "merge":
        return "merged";
      case "update": {
        // GitLab sets `oldrev` on `update` webhooks only when new commits were pushed.
        if (CodeHostText.readString(data.attrs["oldrev"])) {
          return "synchronize";
        }

        const draftChange: JSONObject | undefined = asObject(
          data.changes?.["draft"],
        );

        if (
          draftChange?.["previous"] === true &&
          draftChange?.["current"] === false
        ) {
          return "ready_for_review";
        }

        const titleChange: JSONObject | undefined = asObject(
          data.changes?.["title"],
        );
        const previousTitle: string = CodeHostText.readString(
          titleChange?.["previous"],
        );

        if (previousTitle && isDraftTitle(previousTitle) && !data.isDraft) {
          return "ready_for_review";
        }

        return "other";
      }
      default:
        return "other";
    }
  }

  private static parsePipelineHook(data: {
    payload: JSONObject;
    repository: CodeHostWebhookRepositoryRef | null;
    deliveryId: string | undefined;
    rawEvent: string;
  }): CodeHostWebhookEvent {
    const unsupported: (reason: string) => CodeHostWebhookEvent = (
      reason: string,
    ): CodeHostWebhookEvent => {
      return {
        kind: CodeHostWebhookEventKind.Unsupported,
        provider: CodeRepositoryType.GitLab,
        hostLabel: "GitLab",
        ...(data.deliveryId ? { deliveryId: data.deliveryId } : {}),
        ...(data.repository ? { repository: data.repository } : {}),
        rawEvent: data.rawEvent,
        reason,
      };
    };

    if (!data.repository) {
      return unsupported("missing-repository");
    }

    const attrs: JSONObject | undefined = asObject(
      data.payload["object_attributes"],
    );

    if (!attrs) {
      return unsupported("missing-pipeline-attributes");
    }

    const status: string = CodeHostText.readString(
      attrs["status"],
    ).toLowerCase();

    if (!status) {
      return unsupported("missing-pipeline-status");
    }

    const commit: JSONObject | undefined = asObject(data.payload["commit"]);
    const mergeRequest: JSONObject | undefined = asObject(
      data.payload["merge_request"],
    );
    const pipelineId: number | null = readPositiveInteger(attrs["id"]);
    const pullRequestNumber: number | null = readPositiveInteger(
      mergeRequest?.["iid"],
    );
    const ref: string =
      CodeHostText.readString(attrs["ref"]) ||
      CodeHostText.readString(mergeRequest?.["source_branch"]);
    const headSha: string =
      CodeHostText.readString(attrs["sha"]) ||
      CodeHostText.readString(commit?.["id"]);

    return {
      kind: CodeHostWebhookEventKind.Pipeline,
      provider: CodeRepositoryType.GitLab,
      hostLabel: "GitLab",
      ...(data.deliveryId ? { deliveryId: data.deliveryId } : {}),
      repository: data.repository,
      ...(pipelineId !== null ? { pipelineId } : {}),
      ref,
      headSha,
      status,
      ...(pullRequestNumber !== null ? { pullRequestNumber } : {}),
    };
  }
}
