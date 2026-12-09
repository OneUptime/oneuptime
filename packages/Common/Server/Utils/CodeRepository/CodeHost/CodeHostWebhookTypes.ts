import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import { GitHubCommandSurface } from "../../../../Types/CodeRepository/GitHubCommand";

/*
 * Host-agnostic normalized webhook shapes produced by GitLabWebhookParser
 * and ForgejoWebhookParser and consumed by CodeHostWebhookHandler.
 *
 * Pure data types and header lookup helpers: no network, no database.
 */

export type WebhookHeaderValue = string | Array<string> | undefined;
export type WebhookHeaders = Record<string, WebhookHeaderValue>;

export enum CodeHostWebhookEventKind {
  Comment = "Comment",
  PullRequest = "PullRequest",
  Pipeline = "Pipeline",
  Unsupported = "Unsupported",
}

export enum CodeHostCommentKind {
  IssueComment = "IssueComment",
  PullRequestComment = "PullRequestComment",
  DiffComment = "DiffComment",
}

export type CodeHostPullRequestAction =
  | "opened"
  | "reopened"
  | "synchronize"
  | "ready_for_review"
  | "closed"
  | "merged"
  | "review_requested"
  | "other";

export type CodeHostCommentAction = "created" | "edited" | "deleted" | "other";

export type CodeHostWebhookProvider =
  | CodeRepositoryType.GitLab
  | CodeRepositoryType.Forgejo;

export interface CodeHostWebhookRepositoryRef {
  // GitLab project id or Forgejo/Gitea repository id (as a string).
  externalId?: string | undefined;
  // Owner or full group path (supports nested GitLab groups like "acme/backend").
  organizationName: string;
  repositoryName: string;
  // Repository web page URL from the payload, when present.
  webUrl?: string | undefined;
}

export interface CodeHostWebhookActor {
  // Numeric or string user id from the host (used by GitLab's member API).
  id?: string | undefined;
  login: string;
  isBot: boolean;
}

export interface CodeHostCommentWebhookEvent {
  kind: CodeHostWebhookEventKind.Comment;
  provider: CodeHostWebhookProvider;
  // Human-readable host name for logs and messages ("GitLab", "Forgejo", "Gitea").
  hostLabel: string;
  deliveryId?: string | undefined;
  repository: CodeHostWebhookRepositoryRef;
  sender: CodeHostWebhookActor;
  action: CodeHostCommentAction;
  surface: GitHubCommandSurface;
  commentKind: CodeHostCommentKind;
  conversationNumber: number;
  conversationUrl?: string | undefined;
  conversationTitle?: string | undefined;
  commentId?: number | undefined;
  body: string;
  // Previous body when action === "edited", to avoid re-triggering existing mentions.
  bodyBeforeEdit?: string | undefined;
  // True for automated host system notes (such as GitLab system=true notes).
  isSystemNote?: boolean | undefined;
}

export interface CodeHostPullRequestWebhookEvent {
  kind: CodeHostWebhookEventKind.PullRequest;
  provider: CodeHostWebhookProvider;
  hostLabel: string;
  deliveryId?: string | undefined;
  repository: CodeHostWebhookRepositoryRef;
  sender: CodeHostWebhookActor;
  author: CodeHostWebhookActor;
  action: CodeHostPullRequestAction;
  pullRequestNumber: number;
  title: string;
  htmlUrl?: string | undefined;
  isOpen: boolean;
  isMerged: boolean;
  isDraft: boolean;
  isFromFork: boolean;
  headSha: string;
  headRefName: string;
  baseRefName: string;
  mergeCommitSha?: string | undefined;
  mergedAt?: Date | undefined;
  requestedReviewerLogin?: string | undefined;
}

export interface CodeHostPipelineWebhookEvent {
  kind: CodeHostWebhookEventKind.Pipeline;
  provider: CodeHostWebhookProvider;
  hostLabel: string;
  deliveryId?: string | undefined;
  repository: CodeHostWebhookRepositoryRef;
  pipelineId?: number | undefined;
  ref: string;
  headSha: string;
  status: string;
  // Merge request iid when the pipeline is associated with a merge request.
  pullRequestNumber?: number | undefined;
}

export interface CodeHostUnsupportedWebhookEvent {
  kind: CodeHostWebhookEventKind.Unsupported;
  provider: CodeHostWebhookProvider;
  hostLabel: string;
  deliveryId?: string | undefined;
  repository?: CodeHostWebhookRepositoryRef | undefined;
  rawEvent: string;
  reason: string;
}

export type CodeHostWebhookEvent =
  | CodeHostCommentWebhookEvent
  | CodeHostPullRequestWebhookEvent
  | CodeHostPipelineWebhookEvent
  | CodeHostUnsupportedWebhookEvent;

/*
 * Case-insensitive header lookup that handles both Express lowercase headers
 * and mixed-case header objects passed by callers or tests.
 */
export function getWebhookHeader(
  headers: WebhookHeaders | undefined,
  headerName: string,
): string | undefined {
  if (!headers) {
    return undefined;
  }

  const wanted: string = headerName.toLowerCase();

  for (const [key, value] of Object.entries(headers)) {
    if (key.toLowerCase() !== wanted) {
      continue;
    }

    if (Array.isArray(value)) {
      const first: string | undefined = value.find((entry: string): boolean => {
        return typeof entry === "string" && entry.trim().length > 0;
      });

      return first !== undefined ? first : undefined;
    }

    if (typeof value === "string") {
      return value;
    }
  }

  return undefined;
}

/*
 * Pure bot-login detector shared by the webhook parsers (no server/DB
 * imports): GitHub-style `[bot]`, GitLab project/group access token users
 * (`project_<id>_bot_<hash>`, `group_<id>_bot_<hash>`), and conventional
 * `-bot` / `_bot` suffixes.
 */
export function isCodeHostBotLogin(login: string | null | undefined): boolean {
  const name: string = (login || "").trim().toLowerCase();

  if (!name) {
    return false;
  }

  if (
    name.endsWith("[bot]") ||
    name.endsWith("-bot") ||
    name.endsWith("_bot")
  ) {
    return true;
  }

  for (const prefix of ["project_", "group_"]) {
    if (!name.startsWith(prefix)) {
      continue;
    }

    const rest: string = name.substring(prefix.length);
    const underscore: number = rest.indexOf("_");
    const id: string = underscore > 0 ? rest.substring(0, underscore) : "";

    if (
      id &&
      Array.from(id).every((character: string): boolean => {
        return character >= "0" && character <= "9";
      }) &&
      rest.substring(underscore).startsWith("_bot")
    ) {
      return true;
    }
  }

  return false;
}
