import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import AIRunService from "../../../Services/AIRunService";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import ProjectService from "../../../Services/ProjectService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import FixPullRequestRead, {
  FixPullRequestCiRead,
} from "../../AI/CodeFix/FixPullRequestRead";
import FixRunBudget from "../../AI/CodeFix/FixRunBudget";
import ProductBrandingText from "../../ProductBrandingText";
import GitHubCommandParser from "../GitHub/GitHubCommandParser";
import GitHubReplyComposer from "../GitHub/GitHubReplyComposer";
import GitHubRunReply from "../GitHub/GitHubRunReply";
import {
  AuthorWriteAccess,
  ONEUPTIME_BRANCH_PREFIX,
  isBotLogin,
} from "../ProductionReview/ProductionReviewHost";
import ProductionReviewQueue from "../ProductionReview/ProductionReviewQueue";
import CodeHostAccess, {
  CODE_HOST_REPOSITORY_SELECT,
  CodeHostConnectionApi,
} from "./CodeHostAccess";
import {
  CodeHostCiSummary,
  CodeHostComment,
  CodeHostPullRequestDetails,
  CodeHostPullRequestState,
} from "./CodeHostTypes";
import ForgejoApi from "./ForgejoApi";
import ForgejoWebhookParser from "./ForgejoWebhookParser";
import GitLabApi from "./GitLabApi";
import GitLabWebhookParser from "./GitLabWebhookParser";
import {
  CodeHostCommentKind,
  CodeHostCommentWebhookEvent,
  CodeHostPipelineWebhookEvent,
  CodeHostPullRequestAction,
  CodeHostPullRequestWebhookEvent,
  CodeHostWebhookActor,
  CodeHostWebhookEvent,
  CodeHostWebhookEventKind,
  CodeHostWebhookProvider,
  CodeHostWebhookRepositoryRef,
  WebhookHeaders,
} from "./CodeHostWebhookTypes";
import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import Project from "../../../../Models/DatabaseModels/Project";
import AIRunStatus, {
  AIRunStatusHelper,
} from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import CodeFixTaskContext, {
  CodeHostCommandTaskContext,
  CodeHostPullRequestTaskContext,
  getCodeHostCommandConversationNumber,
  getCodeHostCommandTaskContext,
  getCodeHostPullRequestTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import CodeFixTaskType from "../../../../Types/AI/CodeFixTaskType";
import {
  CODE_TASK_LIMITS,
  CodeTaskBranchName,
  CodeTaskContextItem,
  CodeTaskContextType,
  CodeTaskRequest,
} from "../../../../Types/AI/CodeTask";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { CodeRepositorySetting } from "../../../../Types/CodeRepository/CodeRepositorySetting";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import GitHubCommandType, {
  GitHubCommand,
  GitHubCommandSurface,
  isConversationalCommand,
} from "../../../../Types/CodeRepository/GitHubCommand";
import { ProductionReviewTrigger } from "../../../../Types/CodeRepository/ProductionReview";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

export * from "./CodeHostWebhookTypes";

/*
 * Host-agnostic webhook ingestion and interactive `@oneuptime` command
 * dispatch for GitLab, Forgejo, and Gitea repositories.
 *
 * Mirrors the safety guarantees of GitHubWebhookHandler:
 *   - Every incoming webhook is verified against the repository's encrypted
 *     `secretToken` (timing-safe X-Gitlab-Token or HMAC-SHA256 over rawBody)
 *     and fails closed whenever no secret is configured.
 *   - Delivery deduplication in GlobalCache swallows redeliveries and releases
 *     the fence on unexpected errors so transient failures can be retried.
 *   - Bot accounts and the connection's own account are ignored to prevent
 *     comment loops.
 *   - Commenters without repository write access are refused silently (no
 *     comment posted) so outsiders cannot turn OneUptime into a comment
 *     amplifier on public repositories.
 *   - handleEvent() never throws at its HTTP caller.
 */

export const DEFAULT_CODE_HOST_MENTION_HANDLE: string = "oneuptime";
export const CODE_HOST_WEBHOOK_DELIVERY_NAMESPACE: string =
  "code-host-webhook-delivery";
export const CODE_HOST_WEBHOOK_DELIVERY_TTL_SECONDS: number = 60 * 60 * 6;

const MAX_CONNECTED_REPOSITORY_CANDIDATES: number = 10;
const MAX_FIX_PULL_REQUEST_ROWS: number = 10;

const REVIEWED_PULL_REQUEST_ACTIONS: ReadonlyArray<CodeHostPullRequestAction> =
  ["opened", "reopened", "synchronize", "ready_for_review"];

const TERMINAL_PIPELINE_STATUSES: ReadonlySet<string> = new Set([
  "success",
  "failed",
  "canceled",
  "skipped",
]);

export const CODE_HOST_WEBHOOK_REPOSITORY_SELECT: typeof CODE_HOST_REPOSITORY_SELECT & {
  secretToken: true;
  isGitHubCommandsEnabled: true;
  gitHubTriggerLabel: true;
  isProductionReviewEnabled: true;
  productionReviewPullRequestContent: true;
} = {
  ...CODE_HOST_REPOSITORY_SELECT,
  secretToken: true,
  isGitHubCommandsEnabled: true,
  gitHubTriggerLabel: true,
  isProductionReviewEnabled: true,
  productionReviewPullRequestContent: true,
};

export interface CodeHostWebhookHandlingResult {
  handled: boolean;
  outcome: string;
  aiRunId?: ObjectID | undefined;
}

export type CodeHostWebhookVerificationResult =
  | {
      ok: true;
      codeRepository: CodeRepository;
    }
  | {
      ok: false;
      reason: string;
      errorMessage: string;
    };

export interface ParsedCodeHostCommand {
  command: GitHubCommand;
  matchedHandle: string;
}

const NOT_HANDLED: (outcome: string) => CodeHostWebhookHandlingResult = (
  outcome: string,
): CodeHostWebhookHandlingResult => {
  return { handled: false, outcome };
};

function getUrlOrigin(urlText: string | undefined): string | null {
  if (!urlText) {
    return null;
  }

  try {
    return new URL(urlText).origin.toLowerCase();
  } catch {
    return null;
  }
}

function getPullRequestTerm(
  provider: CodeHostWebhookProvider,
): "merge request" | "pull request" {
  return provider === CodeRepositoryType.GitLab
    ? "merge request"
    : "pull request";
}

function getConversationPrefix(
  provider: CodeHostWebhookProvider,
  surface: GitHubCommandSurface,
): string {
  return provider === CodeRepositoryType.GitLab &&
    surface === GitHubCommandSurface.PullRequest
    ? "!"
    : "#";
}

function truncateText(text: string, maxLength: number): string {
  const normalized: string = (text || "").replace(/\s+/g, " ").trim();

  if (normalized.length <= maxLength) {
    return normalized;
  }

  return `${normalized.substring(0, maxLength - 1).trimEnd()}…`;
}

export default class CodeHostWebhookHandler {
  /*
   * Parses an `@oneuptime` (or `@<botLogin>`) command from comment text using
   * the shared pure GitHubCommandParser so quote stripping, code-fence
   * ignoring, whole-word matching, and verb grammar stay identical across
   * every code host.
   */
  public static parseCommand(data: {
    body: string | null | undefined;
    surface: GitHubCommandSurface;
    mentionHandles?: Array<string | null | undefined> | undefined;
  }): ParsedCodeHostCommand | null {
    if (!data.body || !data.body.trim()) {
      return null;
    }

    const seen: Set<string> = new Set();
    const handles: Array<string> = [];

    for (const candidate of [
      DEFAULT_CODE_HOST_MENTION_HANDLE,
      ...(data.mentionHandles || []),
    ]) {
      const trimmed: string = (candidate || "").trim();

      if (!trimmed) {
        continue;
      }

      const lower: string = trimmed.toLowerCase();

      if (seen.has(lower)) {
        continue;
      }

      seen.add(lower);
      handles.push(trimmed);
    }

    for (const handle of handles) {
      const command: GitHubCommand | null = GitHubCommandParser.parse({
        body: data.body,
        appSlug: handle,
        surface: data.surface,
      });

      if (command) {
        return { command, matchedHandle: handle };
      }
    }

    return null;
  }

  /*
   * Authenticates an incoming GitLab, Forgejo, or Gitea webhook and resolves
   * the exact CodeRepository row it belongs to.
   *
   * Fails closed in every unconfigured or mismatched case:
   *   - Missing auth header or missing rawBody (for HMAC hosts) -> refused.
   *   - CodeRepository without a stored secretToken -> refused.
   *   - Mismatched repository identity on a `:codeRepositoryId` route -> refused.
   */
  @CaptureSpan()
  public static async verifyAndResolveRepository(data: {
    provider: CodeHostWebhookProvider;
    codeRepositoryId?: string | undefined;
    headers: WebhookHeaders | undefined;
    rawBody: string | undefined;
    payload: JSONObject;
  }): Promise<CodeHostWebhookVerificationResult> {
    if (data.provider === CodeRepositoryType.GitLab) {
      const token: string | undefined = GitLabWebhookParser.extractToken(
        data.headers,
      );

      if (!token) {
        return {
          ok: false,
          reason: "missing-token",
          errorMessage: "Missing webhook token.",
        };
      }
    } else {
      if (!ForgejoWebhookParser.hasAnySignatureHeader(data.headers)) {
        return {
          ok: false,
          reason: "missing-signature",
          errorMessage: "Missing webhook signature.",
        };
      }

      if (!data.rawBody) {
        logger.error(
          "Rejecting code host webhook: the raw request body was not captured, so its signature cannot be verified.",
        );
        return {
          ok: false,
          reason: "missing-raw-body",
          errorMessage: "Could not verify webhook signature.",
        };
      }
    }

    const payloadRepo: CodeHostWebhookRepositoryRef | null =
      data.provider === CodeRepositoryType.GitLab
        ? GitLabWebhookParser.extractRepository(data.payload)
        : ForgejoWebhookParser.extractRepository(data.payload);

    const candidates: Array<CodeRepository> =
      await CodeHostWebhookHandler.findCandidateRepositories({
        provider: data.provider,
        codeRepositoryId: data.codeRepositoryId,
        payloadRepo,
      });

    for (const candidate of candidates) {
      if (!candidate.secretToken || candidate.secretToken.trim().length === 0) {
        continue;
      }

      if (
        payloadRepo &&
        !CodeHostWebhookHandler.doesRepositoryMatchPayload({
          provider: data.provider,
          codeRepository: candidate,
          payloadRepo,
        })
      ) {
        continue;
      }

      const verified: boolean =
        data.provider === CodeRepositoryType.GitLab
          ? GitLabWebhookParser.verifySecretToken({
              token: GitLabWebhookParser.extractToken(data.headers),
              secret: candidate.secretToken,
            })
          : ForgejoWebhookParser.verifyHeaders({
              rawBody: data.rawBody,
              secret: candidate.secretToken,
              headers: data.headers,
            }).valid;

      if (verified) {
        return { ok: true, codeRepository: candidate };
      }
    }

    return {
      ok: false,
      reason: "invalid-signature",
      errorMessage:
        data.provider === CodeRepositoryType.GitLab
          ? "Invalid webhook token."
          : "Invalid webhook signature.",
    };
  }

  public static doesRepositoryMatchPayload(data: {
    provider: CodeHostWebhookProvider;
    codeRepository: CodeRepository;
    payloadRepo: CodeHostWebhookRepositoryRef;
  }): boolean {
    const repo: CodeRepository = data.codeRepository;
    const payloadRepo: CodeHostWebhookRepositoryRef = data.payloadRepo;

    const payloadOrigin: string | null = getUrlOrigin(payloadRepo.webUrl);
    const storedOrigin: string | null = getUrlOrigin(
      repo.repositoryUrl?.toString(),
    );

    if (payloadOrigin && storedOrigin && payloadOrigin !== storedOrigin) {
      return false;
    }

    if (
      data.provider === CodeRepositoryType.GitLab &&
      repo.gitLabProjectId &&
      payloadRepo.externalId
    ) {
      return repo.gitLabProjectId.trim() === payloadRepo.externalId.trim();
    }

    const storedOrg: string = (repo.organizationName || "")
      .trim()
      .toLowerCase();
    const storedName: string = (repo.repositoryName || "").trim().toLowerCase();

    if (!storedOrg || !storedName) {
      return false;
    }

    return (
      storedOrg === payloadRepo.organizationName.trim().toLowerCase() &&
      storedName === payloadRepo.repositoryName.trim().toLowerCase()
    );
  }

  @CaptureSpan()
  public static async isDuplicateDelivery(data: {
    provider: CodeHostWebhookProvider;
    codeRepositoryId: string;
    deliveryId: string | undefined;
  }): Promise<boolean> {
    if (!data.deliveryId) {
      return false;
    }

    const key: string = CodeHostWebhookHandler.buildDeliveryKey({
      provider: data.provider,
      codeRepositoryId: data.codeRepositoryId,
      deliveryId: data.deliveryId,
    });

    try {
      const claimed: boolean = await GlobalCache.setStringIfNotExists(
        CODE_HOST_WEBHOOK_DELIVERY_NAMESPACE,
        key,
        "1",
        { expiresInSeconds: CODE_HOST_WEBHOOK_DELIVERY_TTL_SECONDS },
      );

      return !claimed;
    } catch (error) {
      logger.debug(
        `Could not check the code host webhook delivery fence, continuing: ${error}`,
      );
      return false;
    }
  }

  private static async releaseDelivery(data: {
    provider: CodeHostWebhookProvider;
    codeRepositoryId: string;
    deliveryId: string | undefined;
  }): Promise<void> {
    if (!data.deliveryId) {
      return;
    }

    try {
      await GlobalCache.deleteKey(
        CODE_HOST_WEBHOOK_DELIVERY_NAMESPACE,
        CodeHostWebhookHandler.buildDeliveryKey({
          provider: data.provider,
          codeRepositoryId: data.codeRepositoryId,
          deliveryId: data.deliveryId,
        }),
      );
    } catch (error) {
      logger.debug(
        `Could not release the code host webhook delivery fence for ${data.deliveryId}: ${error}`,
      );
    }
  }

  private static buildDeliveryKey(data: {
    provider: CodeHostWebhookProvider;
    codeRepositoryId: string;
    deliveryId: string;
  }): string {
    return `${data.provider}:${data.codeRepositoryId}:${data.deliveryId}`;
  }

  /*
   * Convenience entrypoint that parses a raw GitLab or Forgejo/Gitea payload
   * and dispatches it through handleEvent().
   */
  @CaptureSpan()
  public static async handleRawWebhook(data: {
    provider: CodeHostWebhookProvider;
    hostLabel?: "GitLab" | "Forgejo" | "Gitea" | undefined;
    headers?: WebhookHeaders | undefined;
    event?: string | undefined;
    deliveryId?: string | undefined;
    payload: JSONObject;
    codeRepository: CodeRepository;
  }): Promise<CodeHostWebhookHandlingResult> {
    const parsedEvent: CodeHostWebhookEvent =
      data.provider === CodeRepositoryType.GitLab
        ? GitLabWebhookParser.parse({
            headers: data.headers,
            event: data.event,
            deliveryId: data.deliveryId,
            payload: data.payload,
          })
        : ForgejoWebhookParser.parse({
            headers: data.headers,
            event: data.event,
            deliveryId: data.deliveryId,
            hostLabel:
              data.hostLabel === "Gitea"
                ? "Gitea"
                : data.hostLabel === "Forgejo"
                  ? "Forgejo"
                  : undefined,
            payload: data.payload,
          });

    return await CodeHostWebhookHandler.handleEvent({
      event: parsedEvent,
      codeRepository: data.codeRepository,
    });
  }

  /*
   * Dispatches a normalized webhook event for an already-verified
   * CodeRepository. Never throws at its caller so webhook providers do not
   * enter endless retry loops on malformed or transiently failing events.
   */
  @CaptureSpan()
  public static async handleEvent(data: {
    event: CodeHostWebhookEvent;
    codeRepository: CodeRepository;
  }): Promise<CodeHostWebhookHandlingResult> {
    const event: CodeHostWebhookEvent = data.event;
    const codeRepository: CodeRepository = data.codeRepository;
    const repositoryId: string = codeRepository.id?.toString() || "";

    if (!repositoryId || !codeRepository.projectId) {
      return NOT_HANDLED("no-repository");
    }

    try {
      if (event.kind === CodeHostWebhookEventKind.Unsupported) {
        return NOT_HANDLED(event.reason || "event-not-interactive");
      }

      if (
        await CodeHostWebhookHandler.isDuplicateDelivery({
          provider: event.provider,
          codeRepositoryId: repositoryId,
          deliveryId: event.deliveryId,
        })
      ) {
        logger.debug(
          `Ignoring redelivered ${event.hostLabel} webhook (${event.deliveryId}).`,
        );
        return NOT_HANDLED("duplicate-delivery");
      }

      switch (event.kind) {
        case CodeHostWebhookEventKind.Comment:
          return await CodeHostWebhookHandler.handleCommentEvent({
            event,
            codeRepository,
          });
        case CodeHostWebhookEventKind.PullRequest:
          return await CodeHostWebhookHandler.handlePullRequestEvent({
            event,
            codeRepository,
          });
        case CodeHostWebhookEventKind.Pipeline:
          return await CodeHostWebhookHandler.handlePipelineEvent({
            event,
            codeRepository,
          });
        default:
          return NOT_HANDLED("event-not-interactive");
      }
    } catch (error) {
      logger.error(
        `Failed to handle ${event.hostLabel} webhook (${event.deliveryId || "no-delivery-id"}):`,
      );
      logger.error(error);

      await CodeHostWebhookHandler.releaseDelivery({
        provider: event.provider,
        codeRepositoryId: repositoryId,
        deliveryId: event.deliveryId,
      });

      return NOT_HANDLED("error");
    }
  }

  private static async handleCommentEvent(data: {
    event: CodeHostCommentWebhookEvent;
    codeRepository: CodeRepository;
  }): Promise<CodeHostWebhookHandlingResult> {
    const { event, codeRepository } = data;

    if (event.isSystemNote) {
      return NOT_HANDLED("system-note");
    }

    if (event.action !== "created" && event.action !== "edited") {
      return NOT_HANDLED("action-not-actionable");
    }

    if (!event.body || !event.body.trim()) {
      return NOT_HANDLED("no-comment-body");
    }

    if (
      !event.sender.login ||
      event.sender.isBot ||
      isBotLogin(event.sender.login)
    ) {
      return NOT_HANDLED("bot-sender");
    }

    // Fast path: skip comments with no `@` at all before opening any API client.
    if (!event.body.includes("@")) {
      return NOT_HANDLED("no-mention");
    }

    const api: CodeHostConnectionApi | null =
      await CodeHostAccess.getConnectionApi(codeRepository);

    if (!api) {
      return NOT_HANDLED("repository-not-reachable");
    }

    // Loop guard: never respond to comments authored by the connection's own account.
    if (
      api.accountLogin &&
      event.sender.login.toLowerCase() === api.accountLogin.toLowerCase()
    ) {
      return NOT_HANDLED("self-sender");
    }

    const mentionHandles: Array<string | null | undefined> = [api.accountLogin];
    const parsed: ParsedCodeHostCommand | null =
      CodeHostWebhookHandler.parseCommand({
        body: event.body,
        surface: event.surface,
        mentionHandles,
      });

    if (!parsed) {
      return NOT_HANDLED("no-mention");
    }

    if (
      event.bodyBeforeEdit !== undefined &&
      CodeHostWebhookHandler.parseCommand({
        body: event.bodyBeforeEdit,
        surface: event.surface,
        mentionHandles,
      })
    ) {
      return NOT_HANDLED("mention-already-there-before-edit");
    }

    /*
     * Write-permission check BEFORE replying anything. An outsider on a public
     * repository must receive silence — never a comment reply — so the
     * integration cannot be abused as an unauthenticated comment-poster.
     */
    const access: AuthorWriteAccess =
      await CodeHostWebhookHandler.getActorWriteAccess({
        api,
        actor: event.sender,
      });

    if (access !== AuthorWriteAccess.CanWrite) {
      logger.info(
        `Refusing ${event.hostLabel} command from ${event.sender.login} on ${event.repository.organizationName}/${event.repository.repositoryName}: write access is "${access}".`,
      );
      return NOT_HANDLED("insufficient-permission");
    }

    if (codeRepository.isGitHubCommandsEnabled === false) {
      await CodeHostWebhookHandler.postReply({
        api,
        surface: event.surface,
        conversationNumber: event.conversationNumber,
        conversationUrl: event.conversationUrl,
        body: CodeHostWebhookHandler.composeCommandsDisabledReply({
          codeRepository,
          hostLabel: event.hostLabel,
        }),
      });

      return { handled: true, outcome: "commands-disabled" };
    }

    const { command, matchedHandle } = parsed;

    if (
      !GitHubCommandParser.isSupportedOnSurface({
        commandType: command.commandType,
        surface: event.surface,
      })
    ) {
      await CodeHostWebhookHandler.postReply({
        api,
        surface: event.surface,
        conversationNumber: event.conversationNumber,
        conversationUrl: event.conversationUrl,
        body: CodeHostWebhookHandler.composeUnsupportedOnSurfaceReply({
          commandType: command.commandType,
          provider: event.provider,
        }),
      });

      return { handled: true, outcome: "unsupported-on-surface" };
    }

    if (command.commandType === GitHubCommandType.ProductionReview) {
      return await CodeHostWebhookHandler.requestProductionReview({
        api,
        event,
        codeRepository,
      });
    }

    if (isConversationalCommand(command.commandType)) {
      return await CodeHostWebhookHandler.answerConversationalCommand({
        api,
        event,
        codeRepository,
        command,
        matchedHandle,
      });
    }

    return await CodeHostWebhookHandler.startCommandRun({
      api,
      event,
      codeRepository,
      command,
    });
  }

  private static async answerConversationalCommand(data: {
    api: CodeHostConnectionApi;
    event: CodeHostCommentWebhookEvent;
    codeRepository: CodeRepository;
    command: GitHubCommand;
    matchedHandle: string;
  }): Promise<CodeHostWebhookHandlingResult> {
    const { api, event, codeRepository, command, matchedHandle } = data;

    if (command.commandType === GitHubCommandType.Help) {
      await CodeHostWebhookHandler.postReply({
        api,
        surface: event.surface,
        conversationNumber: event.conversationNumber,
        conversationUrl: event.conversationUrl,
        body: CodeHostWebhookHandler.composeHelpReply({
          handle: matchedHandle,
          provider: event.provider,
        }),
      });

      return { handled: true, outcome: "help" };
    }

    if (!codeRepository.id || !codeRepository.projectId) {
      return NOT_HANDLED("no-repository-for-conversational-command");
    }

    if (command.commandType === GitHubCommandType.Status) {
      const runs: Array<AIRun> =
        await CodeHostWebhookHandler.findNonTerminalRunsForConversation({
          projectId: codeRepository.projectId,
          codeRepositoryId: codeRepository.id,
          conversationNumber: event.conversationNumber,
          surface: event.surface,
        });

      await CodeHostWebhookHandler.postReply({
        api,
        surface: event.surface,
        conversationNumber: event.conversationNumber,
        conversationUrl: event.conversationUrl,
        body: GitHubReplyComposer.status({
          runDescriptions: runs.map((run: AIRun): string => {
            return CodeHostWebhookHandler.describeLiveRun(run, event.provider);
          }),
          runUrlBase: GitHubRunReply.buildProjectRunsUrl(
            codeRepository.projectId,
          ),
        }),
      });

      return { handled: true, outcome: "status" };
    }

    const cancelledCount: number =
      await CodeHostWebhookHandler.cancelRunsForConversation({
        projectId: codeRepository.projectId,
        codeRepositoryId: codeRepository.id,
        conversationNumber: event.conversationNumber,
        surface: event.surface,
        hostLabel: event.hostLabel,
      });

    await CodeHostWebhookHandler.postReply({
      api,
      surface: event.surface,
      conversationNumber: event.conversationNumber,
      conversationUrl: event.conversationUrl,
      body: GitHubReplyComposer.cancelled({ cancelledCount }),
    });

    return { handled: true, outcome: "cancel" };
  }

  private static async requestProductionReview(data: {
    api: CodeHostConnectionApi;
    event: CodeHostCommentWebhookEvent;
    codeRepository: CodeRepository;
  }): Promise<CodeHostWebhookHandlingResult> {
    const { api, event, codeRepository } = data;

    if (!codeRepository.id || !codeRepository.projectId) {
      return NOT_HANDLED("no-repository");
    }

    const pullRequest: CodeHostPullRequestDetails =
      await CodeHostWebhookHandler.fetchPullRequestDetails({
        api,
        pullRequestNumber: event.conversationNumber,
      });

    const term: "merge request" | "pull request" = getPullRequestTerm(
      event.provider,
    );

    if (!pullRequest.isOpen) {
      await CodeHostWebhookHandler.postReply({
        api,
        surface: event.surface,
        conversationNumber: event.conversationNumber,
        conversationUrl: pullRequest.htmlUrl || event.conversationUrl,
        body: GitHubReplyComposer.refusal({
          reason: `This ${term} is already closed, so there is nothing for me to review.`,
        }),
      });

      return { handled: true, outcome: "pull-request-not-open" };
    }

    const isSameAuthor: boolean =
      Boolean(pullRequest.authorLogin) &&
      pullRequest.authorLogin.toLowerCase() ===
        event.sender.login.toLowerCase();

    const isAuthorTrusted: boolean =
      isSameAuthor ||
      (!isBotLogin(pullRequest.authorLogin) &&
        (await CodeHostWebhookHandler.getActorWriteAccess({
          api,
          actor: {
            ...(pullRequest.authorId ? { id: pullRequest.authorId } : {}),
            login: pullRequest.authorLogin,
            isBot: isBotLogin(pullRequest.authorLogin),
          },
        })) === AuthorWriteAccess.CanWrite);

    const run: AIRun = await ProductionReviewQueue.request({
      projectId: codeRepository.projectId,
      codeRepositoryId: codeRepository.id,
      provider: event.provider,
      pullRequestNumber: event.conversationNumber,
      pullRequestTitle: pullRequest.title,
      pullRequestUrl: pullRequest.htmlUrl || event.conversationUrl || undefined,
      headSha: pullRequest.headSha,
      isFromFork: pullRequest.isFromFork,
      trigger: ProductionReviewTrigger.GitHubCommand,
      isAuthorTrusted,
      requestedByLogin: event.sender.login,
      isImmediate: true,
    });

    logger.info(
      `Queued immediate production review (${run.id?.toString()}) from ${event.hostLabel} command on ${event.repository.organizationName}/${event.repository.repositoryName}${getConversationPrefix(event.provider, event.surface)}${event.conversationNumber}.`,
    );

    return {
      handled: true,
      outcome: "production-review-queued",
      aiRunId: run.id || undefined,
    };
  }

  private static async startCommandRun(data: {
    api: CodeHostConnectionApi;
    event: CodeHostCommentWebhookEvent;
    codeRepository: CodeRepository;
    command: GitHubCommand;
  }): Promise<CodeHostWebhookHandlingResult> {
    const { api, event, codeRepository, command } = data;

    if (!codeRepository.id || !codeRepository.projectId) {
      return NOT_HANDLED("no-repository");
    }

    const isPullRequestCommand: boolean =
      event.surface === GitHubCommandSurface.PullRequest;
    const term: "merge request" | "pull request" = getPullRequestTerm(
      event.provider,
    );

    let pullRequest: CodeHostPullRequestDetails | null = null;
    let pullRequestHeadRefName: string | undefined = undefined;
    let isPullRequestFromFork: boolean = false;

    if (isPullRequestCommand) {
      pullRequest = await CodeHostWebhookHandler.fetchPullRequestDetails({
        api,
        pullRequestNumber: event.conversationNumber,
      });

      if (!pullRequest.isOpen) {
        await CodeHostWebhookHandler.postReply({
          api,
          surface: event.surface,
          conversationNumber: event.conversationNumber,
          conversationUrl: pullRequest.htmlUrl || event.conversationUrl,
          body: GitHubReplyComposer.refusal({
            reason: `This ${term} is already closed, so there is nothing for me to do here.`,
          }),
        });

        return { handled: true, outcome: "pull-request-not-open" };
      }

      isPullRequestFromFork = pullRequest.isFromFork;

      if (
        command.commandType === GitHubCommandType.Revise &&
        isPullRequestFromFork
      ) {
        await CodeHostWebhookHandler.postReply({
          api,
          surface: event.surface,
          conversationNumber: event.conversationNumber,
          conversationUrl: pullRequest.htmlUrl || event.conversationUrl,
          body: GitHubReplyComposer.refusal({
            reason: `This ${term} comes from a fork, so I cannot push to its branch. I can still review it — ask me to review instead, or push the branch to this repository if you want me to revise it.`,
          }),
        });

        return { handled: true, outcome: "pull-request-from-fork" };
      }

      if (!isPullRequestFromFork && pullRequest.headRefName) {
        pullRequestHeadRefName = pullRequest.headRefName;
      }
    }

    const conversationUrl: string | undefined =
      pullRequest?.htmlUrl || event.conversationUrl;
    const conversationTitle: string | undefined =
      pullRequest?.title || event.conversationTitle;

    const codeHostCommand: CodeHostCommandTaskContext = {
      codeRepositoryId: codeRepository.id.toString(),
      provider: event.provider,
      organizationName:
        codeRepository.organizationName || event.repository.organizationName,
      repositoryName:
        codeRepository.repositoryName || event.repository.repositoryName,
      commandType: command.commandType,
      instruction: command.instruction,
      ...(isPullRequestCommand
        ? { pullRequestNumber: event.conversationNumber }
        : { issueNumber: event.conversationNumber }),
      ...(pullRequestHeadRefName ? { pullRequestHeadRefName } : {}),
      ...(isPullRequestCommand ? { isPullRequestFromFork } : {}),
      ...(event.commentId ? { triggerCommentId: event.commentId } : {}),
      ...(event.sender.login ? { triggeredByLogin: event.sender.login } : {}),
      ...(event.deliveryId ? { webhookDeliveryId: event.deliveryId } : {}),
    };

    let run: AIRun;

    try {
      run = await CodeHostWebhookHandler.enqueueCommandRun({
        projectId: codeRepository.projectId,
        codeRepositoryId: codeRepository.id,
        hostLabel: event.hostLabel,
        codeHostCommand,
        conversationUrl,
        conversationTitle,
        pullRequest,
      });
    } catch (error) {
      await CodeHostWebhookHandler.postReply({
        api,
        surface: event.surface,
        conversationNumber: event.conversationNumber,
        conversationUrl,
        body: GitHubReplyComposer.refusal({
          reason:
            error instanceof Error
              ? error.message
              : "I could not start that just now.",
        }),
      });

      return { handled: true, outcome: "refused" };
    }

    const projectName: string | undefined =
      await CodeHostWebhookHandler.getProjectName(codeRepository.projectId);
    const runUrl: string = GitHubRunReply.buildRunUrl({
      projectId: codeRepository.projectId,
      aiRunId: run.id!,
    });

    const acknowledgement: CodeHostComment | null =
      await CodeHostWebhookHandler.postReply({
        api,
        surface: event.surface,
        conversationNumber: event.conversationNumber,
        conversationUrl,
        body: GitHubReplyComposer.acknowledgement({
          commandType: command.commandType,
          runUrl,
          instruction: command.instruction,
          projectName,
        }),
      });

    if (acknowledgement?.commentId) {
      try {
        await CodeHostWebhookHandler.recordAcknowledgementComment({
          aiRunId: run.id!,
          codeHostCommand,
          acknowledgementCommentId: acknowledgement.commentId,
        });
      } catch (error) {
        logger.warn(
          `Could not record the acknowledgement comment for run ${run.id?.toString()}: ${error}`,
        );
      }
    }

    logger.info(
      `Queued a ${command.commandType} run (${run.id?.toString()}) from ${event.hostLabel} for ${codeHostCommand.organizationName}/${codeHostCommand.repositoryName}${getConversationPrefix(event.provider, event.surface)}${event.conversationNumber}.`,
    );

    return { handled: true, outcome: "queued", aiRunId: run.id || undefined };
  }

  private static async handlePullRequestEvent(data: {
    event: CodeHostPullRequestWebhookEvent;
    codeRepository: CodeRepository;
  }): Promise<CodeHostWebhookHandlingResult> {
    const { event, codeRepository } = data;

    if (!codeRepository.id || !codeRepository.projectId) {
      return NOT_HANDLED("no-repository");
    }

    let fixOutcome: string | null = null;

    if (
      event.action === "closed" ||
      event.action === "merged" ||
      event.action === "synchronize"
    ) {
      fixOutcome = await CodeHostWebhookHandler.recordFixPullRequestEvent({
        event,
        codeRepository,
      });
    }

    if (event.action === "review_requested") {
      return await CodeHostWebhookHandler.handleReviewRequestedEvent({
        event,
        codeRepository,
      });
    }

    const reviewResult: CodeHostWebhookHandlingResult =
      await CodeHostWebhookHandler.handlePullRequestProductionReview({
        event,
        codeRepository,
      });

    if (reviewResult.handled) {
      return reviewResult;
    }

    if (
      fixOutcome === "fix-pull-request-closed" ||
      fixOutcome === "fix-pull-request-due-for-read"
    ) {
      return { handled: true, outcome: fixOutcome };
    }

    return reviewResult;
  }

  private static async handleReviewRequestedEvent(data: {
    event: CodeHostPullRequestWebhookEvent;
    codeRepository: CodeRepository;
  }): Promise<CodeHostWebhookHandlingResult> {
    const { event, codeRepository } = data;

    if (!event.requestedReviewerLogin) {
      return NOT_HANDLED("reviewer-is-not-this-app");
    }

    if (
      !event.sender.login ||
      event.sender.isBot ||
      isBotLogin(event.sender.login)
    ) {
      return NOT_HANDLED("bot-sender");
    }

    const api: CodeHostConnectionApi | null =
      await CodeHostAccess.getConnectionApi(codeRepository);

    if (!api || !api.accountLogin) {
      return NOT_HANDLED("reviewer-is-not-this-app");
    }

    if (
      event.requestedReviewerLogin.toLowerCase() !==
      api.accountLogin.toLowerCase()
    ) {
      return NOT_HANDLED("reviewer-is-not-this-app");
    }

    const access: AuthorWriteAccess =
      await CodeHostWebhookHandler.getActorWriteAccess({
        api,
        actor: event.sender,
      });

    if (access !== AuthorWriteAccess.CanWrite) {
      return NOT_HANDLED("insufficient-permission");
    }

    if (codeRepository.isGitHubCommandsEnabled === false) {
      await CodeHostWebhookHandler.postReply({
        api,
        surface: GitHubCommandSurface.PullRequest,
        conversationNumber: event.pullRequestNumber,
        conversationUrl: event.htmlUrl,
        body: CodeHostWebhookHandler.composeCommandsDisabledReply({
          codeRepository,
          hostLabel: event.hostLabel,
        }),
      });

      return { handled: true, outcome: "commands-disabled" };
    }

    return await CodeHostWebhookHandler.startCommandRun({
      api,
      event: {
        kind: CodeHostWebhookEventKind.Comment,
        provider: event.provider,
        hostLabel: event.hostLabel,
        deliveryId: event.deliveryId,
        repository: event.repository,
        sender: event.sender,
        action: "created",
        surface: GitHubCommandSurface.PullRequest,
        commentKind: CodeHostCommentKind.PullRequestComment,
        conversationNumber: event.pullRequestNumber,
        conversationUrl: event.htmlUrl,
        conversationTitle: event.title,
        body: "",
      },
      codeRepository,
      command: { commandType: GitHubCommandType.Review, instruction: "" },
    });
  }

  private static async handlePullRequestProductionReview(data: {
    event: CodeHostPullRequestWebhookEvent;
    codeRepository: CodeRepository;
  }): Promise<CodeHostWebhookHandlingResult> {
    const { event, codeRepository } = data;

    if (!REVIEWED_PULL_REQUEST_ACTIONS.includes(event.action)) {
      return NOT_HANDLED("action-not-reviewed");
    }

    if (!event.isOpen || !event.headSha) {
      return NOT_HANDLED("pull-request-not-open");
    }

    if (event.isDraft) {
      return NOT_HANDLED("pull-request-draft");
    }

    if (event.isFromFork) {
      return NOT_HANDLED("pull-request-from-fork");
    }

    if (
      event.sender.isBot ||
      event.author.isBot ||
      isBotLogin(event.sender.login) ||
      isBotLogin(event.author.login)
    ) {
      return NOT_HANDLED("bot-or-unknown-author");
    }

    if (codeRepository.isProductionReviewEnabled !== true) {
      return NOT_HANDLED("production-review-off");
    }

    const api: CodeHostConnectionApi | null =
      await CodeHostAccess.getConnectionApi(codeRepository);

    if (!api) {
      return NOT_HANDLED("repository-not-reachable");
    }

    if (
      api.accountLogin &&
      event.author.login &&
      event.author.login.toLowerCase() === api.accountLogin.toLowerCase() &&
      event.headRefName.toLowerCase().startsWith(ONEUPTIME_BRANCH_PREFIX)
    ) {
      return NOT_HANDLED("own-pull-request");
    }

    const authorActor: CodeHostWebhookActor =
      event.author.id || event.author.login ? event.author : event.sender;

    const authorAccess: AuthorWriteAccess =
      await CodeHostWebhookHandler.getActorWriteAccess({
        api,
        actor: authorActor,
      });

    if (
      authorAccess === AuthorWriteAccess.CannotWrite ||
      (authorAccess === AuthorWriteAccess.NotSaid &&
        event.provider === CodeRepositoryType.GitLab)
    ) {
      return NOT_HANDLED("author-cannot-write");
    }

    const isDifferentSender: boolean =
      Boolean(
        event.sender.id && authorActor.id && event.sender.id !== authorActor.id,
      ) ||
      Boolean(
        event.sender.login &&
          authorActor.login &&
          event.sender.login.toLowerCase() !== authorActor.login.toLowerCase(),
      );

    if (isDifferentSender) {
      const senderAccess: AuthorWriteAccess =
        await CodeHostWebhookHandler.getActorWriteAccess({
          api,
          actor: event.sender,
        });

      if (
        senderAccess === AuthorWriteAccess.CannotWrite ||
        (senderAccess === AuthorWriteAccess.NotSaid &&
          event.provider === CodeRepositoryType.GitLab)
      ) {
        return NOT_HANDLED("sender-cannot-write");
      }
    }

    const run: AIRun = await ProductionReviewQueue.request({
      projectId: codeRepository.projectId!,
      codeRepositoryId: codeRepository.id!,
      provider: event.provider,
      pullRequestNumber: event.pullRequestNumber,
      pullRequestTitle: event.title,
      pullRequestUrl: event.htmlUrl || undefined,
      headSha: event.headSha,
      isFromFork: false,
      trigger: ProductionReviewTrigger.PullRequestChanged,
      isAuthorTrusted: true,
      requestedByLogin: event.sender.login || event.author.login || undefined,
    });

    logger.debug(
      `Production review of ${event.hostLabel} ${event.repository.organizationName}/${event.repository.repositoryName}${getConversationPrefix(event.provider, GitHubCommandSurface.PullRequest)}${event.pullRequestNumber} asked for (${event.action}).`,
    );

    return {
      handled: true,
      outcome: "production-review-queued",
      aiRunId: run.id || undefined,
    };
  }

  private static async recordFixPullRequestEvent(data: {
    event: CodeHostPullRequestWebhookEvent;
    codeRepository: CodeRepository;
  }): Promise<string | null> {
    const { event, codeRepository } = data;

    try {
      const rows: Array<AIAgentTaskPullRequest> =
        await AIAgentTaskPullRequestService.findBy({
          query: {
            codeRepositoryId: codeRepository.id!,
            pullRequestNumber: event.pullRequestNumber,
            pullRequestState: PullRequestState.Open,
          },
          select: {
            _id: true,
            projectId: true,
            aiRunId: true,
            pullRequestNumber: true,
            ciStatus: true,
            productionCheck: true,
            productionBaseline: true,
          },
          limit: MAX_FIX_PULL_REQUEST_ROWS,
          skip: 0,
          props: { isRoot: true },
        });

      if (rows.length === 0) {
        return "no-fix-pull-request";
      }

      const label: string = `${event.repository.organizationName}/${event.repository.repositoryName}${getConversationPrefix(event.provider, GitHubCommandSurface.PullRequest)}${event.pullRequestNumber}`;

      if (event.action === "synchronize") {
        for (const row of rows) {
          await AIAgentTaskPullRequestService.updateOneById({
            id: row.id!,
            data: { nextSyncAt: OneUptimeDate.getCurrentDate() },
            props: { isRoot: true },
          });
        }

        return "fix-pull-request-due-for-read";
      }

      const newState: PullRequestState =
        event.isMerged || event.action === "merged"
          ? PullRequestState.Merged
          : PullRequestState.Closed;

      const ci: FixPullRequestCiRead | null =
        await CodeHostWebhookHandler.readPullRequestCiBestEffort({
          codeRepository,
          pullRequestNumber: event.pullRequestNumber,
          headSha: event.headSha,
        });

      const taskTypeByRunId: Map<string, CodeFixTaskType> = new Map();

      for (const row of rows) {
        await FixPullRequestRead.record({
          pullRequest: row,
          state: newState,
          mergeCommitSha: event.mergeCommitSha,
          mergedAt: event.mergedAt,
          ci,
          label,
          taskTypeByRunId,
        });
      }

      return "fix-pull-request-closed";
    } catch (error) {
      logger.error(
        `Could not record ${event.hostLabel} pull request event against AI agent pull requests:`,
      );
      logger.error(error);
      return null;
    }
  }

  private static async handlePipelineEvent(data: {
    event: CodeHostPipelineWebhookEvent;
    codeRepository: CodeRepository;
  }): Promise<CodeHostWebhookHandlingResult> {
    const { event, codeRepository } = data;

    if (!TERMINAL_PIPELINE_STATUSES.has(event.status.toLowerCase())) {
      return NOT_HANDLED("pipeline-not-completed");
    }

    let rows: Array<AIAgentTaskPullRequest> = [];

    if (event.pullRequestNumber !== undefined) {
      rows = await AIAgentTaskPullRequestService.findBy({
        query: {
          codeRepositoryId: codeRepository.id!,
          pullRequestNumber: event.pullRequestNumber,
          pullRequestState: PullRequestState.Open,
        },
        select: {
          _id: true,
          projectId: true,
          aiRunId: true,
          pullRequestNumber: true,
          ciStatus: true,
        },
        limit: MAX_FIX_PULL_REQUEST_ROWS,
        skip: 0,
        props: { isRoot: true },
      });
    } else if (event.ref) {
      rows = await AIAgentTaskPullRequestService.findBy({
        query: {
          codeRepositoryId: codeRepository.id!,
          headRefName: event.ref,
          pullRequestState: PullRequestState.Open,
        },
        select: {
          _id: true,
          projectId: true,
          aiRunId: true,
          pullRequestNumber: true,
          ciStatus: true,
        },
        limit: MAX_FIX_PULL_REQUEST_ROWS,
        skip: 0,
        props: { isRoot: true },
      });
    } else {
      return NOT_HANDLED("no-pipeline-target");
    }

    if (rows.length === 0) {
      return NOT_HANDLED("no-fix-pull-request");
    }

    const ci: FixPullRequestCiRead = GitLabApi.summarizePipeline({
      status: event.status,
    });
    const taskTypeByRunId: Map<string, CodeFixTaskType> = new Map();

    for (const row of rows) {
      const label: string = `${event.repository.organizationName}/${event.repository.repositoryName}!${row.pullRequestNumber || event.pullRequestNumber || event.ref}`;

      await FixPullRequestRead.record({
        pullRequest: row,
        state: PullRequestState.Open,
        ci,
        label,
        taskTypeByRunId,
      });
    }

    return { handled: true, outcome: "fix-pull-request-ci-read" };
  }

  /*
   * Queries the host API for whether `actor` has write (push) permission on
   * the repository. Always fails closed (CannotWrite) on errors or missing
   * identities.
   */
  public static async getActorWriteAccess(data: {
    api: CodeHostConnectionApi;
    actor: CodeHostWebhookActor;
  }): Promise<AuthorWriteAccess> {
    const { api, actor } = data;

    if (!actor.id && !actor.login) {
      return AuthorWriteAccess.CannotWrite;
    }

    try {
      if (api.gitLab) {
        const gitLab: GitLabApi = api.gitLab;
        let level: number = -1;

        if (actor.id) {
          level = await api.call(() => {
            return gitLab.getMemberAccessLevel({
              project: api.gitLabProject,
              userId: actor.id!,
            });
          });
        } else if (actor.login) {
          level = await api.call(() => {
            return gitLab.getMemberAccessLevelByUsername({
              project: api.gitLabProject,
              username: actor.login,
            });
          });
        }

        return GitLabApi.canPush(level)
          ? AuthorWriteAccess.CanWrite
          : AuthorWriteAccess.CannotWrite;
      }

      if (api.forgejo) {
        const forgejo: ForgejoApi = api.forgejo;
        const permission: string | null = await api.call(() => {
          return forgejo.getUserPermission({
            owner: api.owner,
            name: api.name,
            login: actor.login,
          });
        });

        if (permission === null) {
          return AuthorWriteAccess.NotSaid;
        }

        return ForgejoApi.canPush(permission)
          ? AuthorWriteAccess.CanWrite
          : AuthorWriteAccess.CannotWrite;
      }

      return AuthorWriteAccess.CannotWrite;
    } catch (error) {
      logger.warn(
        `Could not check repository write permission for ${actor.login || actor.id}: ${error}`,
      );
      return AuthorWriteAccess.CannotWrite;
    }
  }

  private static async findCandidateRepositories(data: {
    provider: CodeHostWebhookProvider;
    codeRepositoryId?: string | undefined;
    payloadRepo: CodeHostWebhookRepositoryRef | null;
  }): Promise<Array<CodeRepository>> {
    if (data.codeRepositoryId) {
      if (!ObjectID.isValidUUID(data.codeRepositoryId)) {
        return [];
      }

      const found: CodeRepository | null =
        await CodeRepositoryService.findOneBy({
          query: {
            _id: data.codeRepositoryId,
            repositoryHostedAt: data.provider,
          },
          select: CODE_HOST_WEBHOOK_REPOSITORY_SELECT,
          props: { isRoot: true },
        });

      return found ? [found] : [];
    }

    if (!data.payloadRepo) {
      return [];
    }

    if (
      data.provider === CodeRepositoryType.GitLab &&
      data.payloadRepo.externalId
    ) {
      const byProjectId: Array<CodeRepository> =
        await CodeRepositoryService.findBy({
          query: {
            repositoryHostedAt: CodeRepositoryType.GitLab,
            gitLabProjectId: data.payloadRepo.externalId,
          },
          select: CODE_HOST_WEBHOOK_REPOSITORY_SELECT,
          sort: { createdAt: SortOrder.Ascending },
          limit: MAX_CONNECTED_REPOSITORY_CANDIDATES,
          skip: 0,
          props: { isRoot: true },
        });

      if (byProjectId.length > 0) {
        return byProjectId;
      }
    }

    return await CodeRepositoryService.findBy({
      query: {
        repositoryHostedAt: data.provider,
        organizationName: data.payloadRepo.organizationName,
        repositoryName: data.payloadRepo.repositoryName,
      },
      select: CODE_HOST_WEBHOOK_REPOSITORY_SELECT,
      sort: { createdAt: SortOrder.Ascending },
      limit: MAX_CONNECTED_REPOSITORY_CANDIDATES,
      skip: 0,
      props: { isRoot: true },
    });
  }

  private static async fetchPullRequestDetails(data: {
    api: CodeHostConnectionApi;
    pullRequestNumber: number;
  }): Promise<CodeHostPullRequestDetails> {
    if (data.api.gitLab) {
      const gitLab: GitLabApi = data.api.gitLab;

      return await data.api.call(() => {
        return gitLab.getMergeRequest({
          project: data.api.gitLabProject,
          iid: data.pullRequestNumber,
        });
      });
    }

    if (data.api.forgejo) {
      const forgejo: ForgejoApi = data.api.forgejo;

      return await data.api.call(() => {
        return forgejo.getPullRequest({
          owner: data.api.owner,
          name: data.api.name,
          number: data.pullRequestNumber,
        });
      });
    }

    throw new BadDataException("Code host API client is not configured.");
  }

  private static async readPullRequestCiBestEffort(data: {
    codeRepository: CodeRepository;
    pullRequestNumber: number;
    headSha: string;
  }): Promise<FixPullRequestCiRead | null> {
    try {
      const api: CodeHostConnectionApi | null =
        await CodeHostAccess.getConnectionApi(data.codeRepository);

      if (!api) {
        return null;
      }

      if (api.gitLab) {
        const gitLab: GitLabApi = api.gitLab;
        const state: CodeHostPullRequestState & { ci: CodeHostCiSummary } =
          await api.call(() => {
            return gitLab.getMergeRequestState({
              project: api.gitLabProject,
              iid: data.pullRequestNumber,
            });
          });

        return state.ci;
      }

      if (api.forgejo && data.headSha) {
        const forgejo: ForgejoApi = api.forgejo;

        return await api.call(() => {
          return forgejo.getCiSummary({
            owner: api.owner,
            name: api.name,
            ref: data.headSha,
          });
        });
      }

      return null;
    } catch (error) {
      logger.debug(
        `Could not read CI status for pull request ${data.pullRequestNumber}: ${error}`,
      );
      return null;
    }
  }

  public static async findNonTerminalRunsForConversation(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    conversationNumber: number;
    surface: GitHubCommandSurface;
  }): Promise<Array<AIRun>> {
    const activeRuns: Array<AIRun> = await AIRunService.findBy({
      query: {
        projectId: data.projectId,
        codeRepositoryId: data.codeRepositoryId,
        runType: AIRunType.CodeFix,
        status: QueryHelper.notIn(AIRunStatusHelper.terminalStatuses()),
      },
      select: {
        _id: true,
        status: true,
        codeFixTaskType: true,
        taskContext: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: { isRoot: true },
    });

    return activeRuns.filter((run: AIRun): boolean => {
      const command: CodeHostCommandTaskContext | null =
        getCodeHostCommandTaskContext(run.taskContext);

      if (command) {
        const commandSurface: GitHubCommandSurface =
          command.pullRequestNumber !== undefined
            ? GitHubCommandSurface.PullRequest
            : GitHubCommandSurface.Issue;

        return (
          command.codeRepositoryId === data.codeRepositoryId.toString() &&
          commandSurface === data.surface &&
          getCodeHostCommandConversationNumber(command) ===
            data.conversationNumber
        );
      }

      if (data.surface === GitHubCommandSurface.PullRequest) {
        const prContext: CodeHostPullRequestTaskContext | null =
          getCodeHostPullRequestTaskContext(run.taskContext);

        if (prContext) {
          return (
            prContext.codeRepositoryId === data.codeRepositoryId.toString() &&
            prContext.pullRequestNumber === data.conversationNumber
          );
        }
      }

      return false;
    });
  }

  public static async findNonTerminalCommandRun(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    conversationNumber: number;
    surface: GitHubCommandSurface;
    commandType: GitHubCommandType;
  }): Promise<AIRun | null> {
    const runs: Array<AIRun> =
      await CodeHostWebhookHandler.findNonTerminalRunsForConversation({
        projectId: data.projectId,
        codeRepositoryId: data.codeRepositoryId,
        conversationNumber: data.conversationNumber,
        surface: data.surface,
      });

    return (
      runs.find((run: AIRun): boolean => {
        const command: CodeHostCommandTaskContext | null =
          getCodeHostCommandTaskContext(run.taskContext);

        return command?.commandType === data.commandType;
      }) || null
    );
  }

  public static async cancelRunsForConversation(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    conversationNumber: number;
    surface: GitHubCommandSurface;
    hostLabel: string;
  }): Promise<number> {
    const runs: Array<AIRun> =
      await CodeHostWebhookHandler.findNonTerminalRunsForConversation({
        projectId: data.projectId,
        codeRepositoryId: data.codeRepositoryId,
        conversationNumber: data.conversationNumber,
        surface: data.surface,
      });

    let cancelledCount: number = 0;

    for (const run of runs) {
      if (!run.id || !run.status) {
        continue;
      }

      const transitioned: number = await AIRunService.attemptStatusTransition({
        aiRunId: run.id,
        fromStatus: run.status,
        set: {
          status: AIRunStatus.Cancelled,
          completedAt: OneUptimeDate.getCurrentDate(),
          errorMessage: `Cancelled from ${data.hostLabel}.`,
        },
      });

      cancelledCount += transitioned;
    }

    return cancelledCount;
  }

  private static async enqueueCommandRun(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    hostLabel: string;
    codeHostCommand: CodeHostCommandTaskContext;
    conversationUrl?: string | undefined;
    conversationTitle?: string | undefined;
    pullRequest: CodeHostPullRequestDetails | null;
  }): Promise<AIRun> {
    const surface: GitHubCommandSurface =
      data.codeHostCommand.pullRequestNumber !== undefined
        ? GitHubCommandSurface.PullRequest
        : GitHubCommandSurface.Issue;
    const conversationNumber: number = getCodeHostCommandConversationNumber(
      data.codeHostCommand,
    );

    const existingRun: AIRun | null =
      await CodeHostWebhookHandler.findNonTerminalCommandRun({
        projectId: data.projectId,
        codeRepositoryId: data.codeRepositoryId,
        conversationNumber,
        surface,
        commandType: data.codeHostCommand.commandType,
      });

    if (existingRun) {
      throw new BadDataException(
        "I am already working on this — I will comment here when I am done.",
      );
    }

    await FixRunBudget.assertWithinBudget(data.projectId, {});

    const request: CodeTaskRequest =
      CodeHostWebhookHandler.buildCodeTaskRequest({
        hostLabel: data.hostLabel,
        codeHostCommand: data.codeHostCommand,
        conversationUrl: data.conversationUrl,
        conversationTitle: data.conversationTitle,
      });

    const taskContext: CodeFixTaskContext = {
      request,
      codeHostCommand: data.codeHostCommand,
      ...(data.pullRequest
        ? {
            codeHostPullRequest: {
              codeRepositoryId: data.codeRepositoryId.toString(),
              provider: data.codeHostCommand.provider,
              pullRequestNumber: data.pullRequest.number,
              ...(data.pullRequest.htmlUrl
                ? { pullRequestUrl: data.pullRequest.htmlUrl }
                : {}),
              isPullRequestFromFork: data.pullRequest.isFromFork,
              ...(data.codeHostCommand.triggeredByLogin
                ? { triggeredByLogin: data.codeHostCommand.triggeredByLogin }
                : {}),
            },
          }
        : {}),
    };

    const prefix: string = getConversationPrefix(
      data.codeHostCommand.provider as CodeHostWebhookProvider,
      surface,
    );
    const titleBase: string = data.conversationTitle
      ? `${data.hostLabel} ${prefix}${conversationNumber}: ${data.conversationTitle}`
      : `${data.hostLabel} ${prefix}${conversationNumber} (${data.codeHostCommand.commandType})`;

    const run: AIRun = new AIRun();
    run.projectId = data.projectId;
    run.runType = AIRunType.CodeFix;
    run.codeFixTaskType = CodeFixTaskType.CodeRequest;
    run.status = AIRunStatus.Queued;
    run.codeRepositoryId = data.codeRepositoryId;
    run.title = truncateText(titleBase, CODE_TASK_LIMITS.maxTitleLength);
    run.taskContext = taskContext;

    return await AIRunService.create({
      data: run,
      props: { isRoot: true },
    });
  }

  private static buildCodeTaskRequest(data: {
    hostLabel: string;
    codeHostCommand: CodeHostCommandTaskContext;
    conversationUrl?: string | undefined;
    conversationTitle?: string | undefined;
  }): CodeTaskRequest {
    const command: CodeHostCommandTaskContext = data.codeHostCommand;
    const isPullRequest: boolean = command.pullRequestNumber !== undefined;
    const term: "merge request" | "pull request" = getPullRequestTerm(
      command.provider as CodeHostWebhookProvider,
    );
    const prefix: string = getConversationPrefix(
      command.provider as CodeHostWebhookProvider,
      isPullRequest
        ? GitHubCommandSurface.PullRequest
        : GitHubCommandSurface.Issue,
    );
    const number: number = getCodeHostCommandConversationNumber(command);

    const lines: Array<string> = [];

    if (command.commandType === GitHubCommandType.Implement) {
      lines.push(
        `Implement ${data.hostLabel} issue ${prefix}${number}${data.conversationTitle ? `: ${data.conversationTitle}` : ""}.`,
      );
    } else if (command.commandType === GitHubCommandType.Revise) {
      lines.push(
        `Revise ${data.hostLabel} ${term} ${prefix}${number}${data.conversationTitle ? `: ${data.conversationTitle}` : ""}.`,
      );
    } else {
      lines.push(
        `Review ${data.hostLabel} ${term} ${prefix}${number}${data.conversationTitle ? `: ${data.conversationTitle}` : ""} without modifying repository branches.`,
      );
    }

    if (command.instruction.trim()) {
      lines.push(`Requested changes:\n${command.instruction.trim()}`);
    }

    const context: Array<CodeTaskContextItem> = [];

    if (data.conversationUrl) {
      context.push({
        type: CodeTaskContextType.Link,
        label: `${data.hostLabel} ${isPullRequest ? term : "issue"} ${prefix}${number}`,
        url: data.conversationUrl,
      });
    }

    const baseBranch: string | undefined =
      command.commandType === GitHubCommandType.Revise &&
      command.pullRequestHeadRefName &&
      CodeTaskBranchName.isValid(command.pullRequestHeadRefName)
        ? command.pullRequestHeadRefName
        : undefined;

    return {
      message: lines.join("\n\n").slice(0, CODE_TASK_LIMITS.maxMessageLength),
      context,
      ...(baseBranch ? { baseBranch } : {}),
    };
  }

  private static async recordAcknowledgementComment(data: {
    aiRunId: ObjectID;
    codeHostCommand: CodeHostCommandTaskContext;
    acknowledgementCommentId: number;
  }): Promise<void> {
    const run: AIRun | null = await AIRunService.findOneById({
      id: data.aiRunId,
      select: { _id: true, taskContext: true },
      props: { isRoot: true },
    });

    const storedContext: CodeFixTaskContext = run?.taskContext || {};

    await AIRunService.updateOneById({
      id: data.aiRunId,
      data: {
        taskContext: {
          ...storedContext,
          codeHostCommand: {
            ...data.codeHostCommand,
            ...(storedContext.codeHostCommand || {}),
            acknowledgementCommentId: data.acknowledgementCommentId,
          },
        },
      } as never,
      props: { isRoot: true },
    });
  }

  private static async postReply(data: {
    api: CodeHostConnectionApi;
    surface: GitHubCommandSurface;
    conversationNumber: number;
    conversationUrl?: string | undefined;
    body: string;
  }): Promise<CodeHostComment | null> {
    try {
      if (data.api.gitLab) {
        const gitLab: GitLabApi = data.api.gitLab;

        if (data.surface === GitHubCommandSurface.PullRequest) {
          return await data.api.call(() => {
            return gitLab.createMergeRequestNote({
              project: data.api.gitLabProject,
              iid: data.conversationNumber,
              body: data.body,
              mergeRequestUrl: data.conversationUrl || data.api.webUrl,
            });
          });
        }

        return await data.api.call(() => {
          return gitLab.createIssueNote({
            project: data.api.gitLabProject,
            iid: data.conversationNumber,
            body: data.body,
            issueUrl: data.conversationUrl || data.api.webUrl,
          });
        });
      }

      if (data.api.forgejo) {
        const forgejo: ForgejoApi = data.api.forgejo;

        return await data.api.call(() => {
          return forgejo.createIssueComment({
            owner: data.api.owner,
            name: data.api.name,
            number: data.conversationNumber,
            body: data.body,
          });
        });
      }

      return null;
    } catch (error) {
      logger.warn(
        `Could not post reply on ${data.api.owner}/${data.api.name}#${data.conversationNumber}: ${error}`,
      );
      return null;
    }
  }

  private static describeLiveRun(
    run: AIRun,
    provider: CodeHostWebhookProvider,
  ): string {
    const command: CodeHostCommandTaskContext | null =
      getCodeHostCommandTaskContext(run.taskContext);
    const term: "merge request" | "pull request" = getPullRequestTerm(provider);

    let action: string = "Working on this thread";

    if (command) {
      switch (command.commandType) {
        case GitHubCommandType.Review:
          action = `Reviewing this ${term}`;
          break;
        case GitHubCommandType.Revise:
          action = `Revising this ${term}`;
          break;
        case GitHubCommandType.Implement:
          action = "Working on this issue";
          break;
        default:
          action = "Working on this thread";
          break;
      }
    } else if (
      run.codeFixTaskType === CodeFixTaskType.GitHubPullRequestProductionReview
    ) {
      action = `Reviewing this ${term} against production`;
    }

    const statusLabel: string =
      run.status === AIRunStatus.Queued
        ? "queued"
        : run.status === AIRunStatus.Running
          ? "in progress"
          : (run.status || "active").toLowerCase();

    return `${action} (${statusLabel})`;
  }

  private static composeCommandsDisabledReply(data: {
    codeRepository: CodeRepository;
    hostLabel: string;
  }): string {
    const settingsUrl: string | null =
      data.codeRepository.id && data.codeRepository.projectId
        ? GitHubRunReply.buildRepositorySettingsUrl({
            projectId: data.codeRepository.projectId,
            codeRepositoryId: data.codeRepository.id,
            setting: CodeRepositorySetting.GitHubCommands,
          })
        : null;

    return GitHubReplyComposer.commandsSwitchedOff({
      productName: ProductBrandingText.getProductName(),
      settingsUrl,
    });
  }

  private static composeUnsupportedOnSurfaceReply(data: {
    commandType: GitHubCommandType;
    provider: CodeHostWebhookProvider;
  }): string {
    const term: "merge request" | "pull request" = getPullRequestTerm(
      data.provider,
    );
    const plural: string = `${term}s`;

    if (data.commandType === GitHubCommandType.ProductionReview) {
      return GitHubReplyComposer.refusal({
        reason: `I can only review ${plural} against production, and this is an issue. Run that command on a ${term}.`,
      });
    }

    if (
      data.commandType === GitHubCommandType.Review ||
      data.commandType === GitHubCommandType.Revise
    ) {
      return GitHubReplyComposer.refusal({
        reason: `I can only ${data.commandType === GitHubCommandType.Review ? "review" : "revise"} ${plural}, and this is an issue. Ask me to implement it instead, or run that command on a ${term}.`,
      });
    }

    return GitHubReplyComposer.refusal({
      reason: `I can only implement issues, and this is a ${term}. Ask me to revise or review it instead.`,
    });
  }

  private static composeHelpReply(data: {
    handle: string;
    provider: CodeHostWebhookProvider;
  }): string {
    if (data.provider !== CodeRepositoryType.GitLab) {
      return GitHubReplyComposer.help({ appSlug: data.handle });
    }

    return [
      "👋 **Here is what you can ask me to do.**",
      "",
      "On a **merge request**:",
      "",
      "```text",
      `@${data.handle} review`,
      `@${data.handle} production review`,
      `@${data.handle} revise this — the retry loop should back off exponentially`,
      "```",
      "",
      "On an **issue**:",
      "",
      "```text",
      `@${data.handle} implement this`,
      `@${data.handle} fix this, but keep the public API unchanged`,
      "```",
      "",
      "Anywhere:",
      "",
      "```text",
      `@${data.handle} status`,
      `@${data.handle} cancel`,
      "```",
      "",
      "A few things worth knowing: I only take commands from people with write access to this repository, I never merge anything, and I open merge requests for a human to review.",
      "",
      "<sub>Posted by OneUptime. Reply in this thread to ask for changes.</sub>",
    ].join("\n");
  }

  private static async getProjectName(
    projectId: ObjectID | undefined,
  ): Promise<string | undefined> {
    if (!projectId) {
      return undefined;
    }

    try {
      const project: Project | null = await ProjectService.findOneById({
        id: projectId,
        select: { _id: true, name: true },
        props: { isRoot: true },
      });

      return project?.name || undefined;
    } catch (error) {
      logger.debug(`Could not read the project name for attribution: ${error}`);
      return undefined;
    }
  }
}
