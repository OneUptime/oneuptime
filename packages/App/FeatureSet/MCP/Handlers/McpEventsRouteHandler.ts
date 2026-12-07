import AccessTokenService from "Common/Server/Services/AccessTokenService";
import ApiKeyService, {
  ResolvedApiKey,
} from "Common/Server/Services/ApiKeyService";
import ProjectService from "Common/Server/Services/ProjectService";
import APIKeyAccessPermission from "Common/Server/Utils/APIKey/AccessPermission";
import PlanCutoffCredentialAccess from "Common/Server/Utils/Billing/PlanCutoffCredentialAccess";
import {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  RequestHandler,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import McpEventBroadcaster, {
  McpSseSubscribeResult,
} from "Common/Server/Utils/Mcp/McpEventBroadcaster";
import McpOAuthConfig from "Common/Server/Utils/Mcp/McpOAuthConfig";
import { PlanCutoffCredential } from "Common/Types/Billing/PlanCutoffCredentials";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import EgressGuardException from "Common/Types/Exception/EgressGuardException";
import PaymentRequiredException from "Common/Types/Exception/PaymentRequiredException";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "Common/Types/HeldPermissions";
import {
  AgentEventWebhookSubscription,
  McpClosedLoopEvent,
  PublicAgentEventWebhookSubscription,
  formatSseComment,
  formatSseEvent,
  formatSseRetry,
  parseMcpEventFilterQuery,
  toPublicWebhookSubscription,
  validateWebhookSubscriptionInput,
} from "Common/Types/Mcp/McpClosedLoopEvent";
import { McpOAuthScopeUtil } from "Common/Types/Mcp/McpOAuthScope";
import ObjectID from "Common/Types/ObjectID";
import Permission, {
  UserTenantAccessPermission,
} from "Common/Types/Permission";
import BearerChallengeBuilder, {
  BearerChallenge,
} from "../OAuth/BearerChallenge";
import RequestGate, { CredentialResolution } from "../OAuth/RequestGate";
import {
  WritePolicy,
  getServerWritePolicy,
  getWritePolicy,
  getWritePolicyRefusal,
} from "../Tools/ToolGenerator";
import { McpCredential, McpCredentialType } from "../Types/McpCredential";

/*
 * LIVE PUSH & OUTBOUND WEBHOOK SUBSCRIPTION ROUTES FOR MCP.
 *
 *   GET    /mcp/events        Authenticated, tenant-scoped SSE notification stream
 *   POST   /mcp/webhooks      Register a signed outbound agent event webhook
 *   GET    /mcp/webhooks      List registered agent event webhooks (secrets omitted)
 *   DELETE /mcp/webhooks/:id  Delete a registered agent event webhook
 *
 * Every endpoint authenticates via MCP OAuth Bearer token or OneUptime project
 * API key, binds strictly to the authenticated credential's projectId, enforces
 * project RBAC permissions and plan cutoffs, and honors MCP_READ_ONLY /
 * MCP_ALLOW_DESTRUCTIVE on mutations.
 */

export const DEFAULT_SSE_HEARTBEAT_INTERVAL_MS: number = 25_000;
export const DEFAULT_SSE_RETRY_MS: number = 5_000;

const MCP_EVENTS_READ_PERMISSIONS: ReadonlyArray<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.CodeAdmin,
  Permission.CodeMember,
  Permission.CodeViewer,
  Permission.ReadCodeRepository,
  Permission.ReadProjectAIAgent,
  Permission.ReadProjectAIAgentTask,
  Permission.ServiceAdmin,
  Permission.ServiceMember,
  Permission.ServiceViewer,
  Permission.ReadAllOperationalResources,
];

const MCP_WEBHOOKS_WRITE_PERMISSIONS: ReadonlyArray<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.CodeAdmin,
  Permission.CodeMember,
  Permission.EditCodeRepository,
  Permission.CreateProjectAIAgent,
  Permission.EditProjectAIAgent,
  Permission.CreateAllOperationalResources,
  Permission.EditAllOperationalResources,
];

const SIGN_IN_REQUIRED_DESCRIPTION: string =
  "Authentication is required for MCP events and webhooks. Sign in with OneUptime, or send a OneUptime API key in the x-api-key header.";

const READ_ONLY_SCOPE_DESCRIPTION: string =
  "This connection was authorized as read-only, and managing MCP event webhooks makes changes. Authorize again and allow read and write access to use it.";

const READ_SCOPE_REQUIRED_DESCRIPTION: string =
  "This connection does not have read access to MCP events.";

interface AuthenticatedEventContext {
  projectId: string;
  authKind: "oauth" | "api-key";
}

export interface SetupMcpEventsRoutesOptions {
  app: ExpressApplication;
  prefix: string;
  corsMiddleware: RequestHandler;
  rateLimitMiddleware: RequestHandler;
  readJsonBody: RequestHandler;
  sendChallenge: (res: ExpressResponse, challenge: BearerChallenge) => void;
}

let heartbeatIntervalMsOverride: number | null = null;

export function setSseHeartbeatIntervalMsForTests(
  intervalMs: number | null,
): void {
  heartbeatIntervalMsOverride = intervalMs;
}

function getSseHeartbeatIntervalMs(): number {
  if (
    heartbeatIntervalMsOverride !== null &&
    Number.isFinite(heartbeatIntervalMsOverride) &&
    heartbeatIntervalMsOverride > 0
  ) {
    return heartbeatIntervalMsOverride;
  }

  return DEFAULT_SSE_HEARTBEAT_INTERVAL_MS;
}

function getEffectiveWritePolicy(): WritePolicy {
  const serverPolicy: WritePolicy = getServerWritePolicy();
  const envPolicy: WritePolicy = getWritePolicy(process.env);

  return {
    readOnly: serverPolicy.readOnly || envPolicy.readOnly,
    allowDestructive:
      serverPolicy.allowDestructive && envPolicy.allowDestructive,
  };
}

function eventsCorsMiddleware(
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
  baseCorsMiddleware: RequestHandler,
): void {
  baseCorsMiddleware(req, res, (err?: unknown): void => {
    if (err) {
      next(err);
      return;
    }

    res.header(
      "Access-Control-Allow-Headers",
      "Content-Type, Accept, Authorization, mcp-protocol-version, x-api-key, Last-Event-ID",
    );
    next();
  });
}

async function authenticateMcpEventRequest(data: {
  req: ExpressRequest;
  res: ExpressResponse;
  requireWrite: boolean;
  sendChallenge: (res: ExpressResponse, challenge: BearerChallenge) => void;
}): Promise<AuthenticatedEventContext | null> {
  const { req, res, requireWrite, sendChallenge } = data;
  const resolution: CredentialResolution =
    await RequestGate.resolveCredential(req);

  if ("challenge" in resolution) {
    sendChallenge(res, resolution.challenge);
    return null;
  }

  const credential: McpCredential = resolution.credential;

  if (credential.type === McpCredentialType.None) {
    if (McpOAuthConfig.isEnabled()) {
      sendChallenge(
        res,
        BearerChallengeBuilder.unauthorized(SIGN_IN_REQUIRED_DESCRIPTION),
      );
      return null;
    }

    res.setHeader("Cache-Control", "no-store");
    res.status(401).json({
      error: "unauthorized",
      error_description: SIGN_IN_REQUIRED_DESCRIPTION,
    });
    return null;
  }

  const requiredPermissions: ReadonlyArray<Permission> = requireWrite
    ? MCP_WEBHOOKS_WRITE_PERMISSIONS
    : MCP_EVENTS_READ_PERMISSIONS;

  if (credential.type === McpCredentialType.OAuth) {
    if (
      requireWrite &&
      !McpOAuthScopeUtil.canWrite(credential.principal.scopes)
    ) {
      sendChallenge(
        res,
        BearerChallengeBuilder.insufficientScope(READ_ONLY_SCOPE_DESCRIPTION),
      );
      return null;
    }

    if (
      !requireWrite &&
      !McpOAuthScopeUtil.canRead(credential.principal.scopes)
    ) {
      sendChallenge(
        res,
        BearerChallengeBuilder.insufficientScope(
          READ_SCOPE_REQUIRED_DESCRIPTION,
        ),
      );
      return null;
    }

    const projectId: ObjectID | undefined =
      credential.principal.grant.projectId;
    if (!projectId) {
      sendChallenge(
        res,
        BearerChallengeBuilder.unauthorized(
          "The access token is not bound to a project.",
        ),
      );
      return null;
    }

    const tenantPermission: UserTenantAccessPermission | null =
      await AccessTokenService.getUserTenantAccessPermission(
        credential.principal.user.id,
        projectId,
      );

    if (!tenantPermission) {
      res.setHeader("Cache-Control", "no-store");
      res.status(403).json({
        error: "forbidden",
        error_description: "You do not have access to this project.",
      });
      return null;
    }

    const held: HeldPermissions = HeldPermissionsUtil.fromRows({
      rows: tenantPermission.permissions,
    });

    if (
      !HeldPermissionsUtil.holdsAnyOf(held, requiredPermissions, {
        projectWideOnly: true,
        labelledBlocksRefuse: true,
      })
    ) {
      res.setHeader("Cache-Control", "no-store");
      res.status(403).json({
        error: "forbidden",
        error_description: requireWrite
          ? "You do not have permission to manage MCP event webhooks in this project."
          : "You do not have permission to read MCP events in this project.",
      });
      return null;
    }

    return {
      projectId: projectId.toString(),
      authKind: "oauth",
    };
  }

  // API key authentication path.
  const trimmedKey: string = credential.apiKey.trim();
  if (!ObjectID.isValidUUID(trimmedKey)) {
    res.setHeader("Cache-Control", "no-store");
    res.status(401).json({
      error: "invalid_api_key",
      error_description: "Invalid API Key.",
    });
    return null;
  }

  const apiKeyRow: ResolvedApiKey | null = await ApiKeyService.findApiKey(
    new ObjectID(trimmedKey),
  );

  if (!apiKeyRow) {
    res.setHeader("Cache-Control", "no-store");
    res.status(401).json({
      error: "invalid_api_key",
      error_description: "Invalid API Key.",
    });
    return null;
  }

  if (await ProjectService.isProjectBlocked(apiKeyRow.projectId)) {
    res.setHeader("Cache-Control", "no-store");
    res.status(403).json({
      error: "project_blocked",
      error_description: "This project has been blocked.",
    });
    return null;
  }

  const planRefusal: PaymentRequiredException | null =
    await PlanCutoffCredentialAccess.getRefusal({
      projectId: apiKeyRow.projectId,
      credential: PlanCutoffCredential.ApiKey,
    });

  if (planRefusal) {
    res.setHeader("Cache-Control", "no-store");
    res.status(402).json({
      error: "payment_required",
      error_description: planRefusal.message,
    });
    return null;
  }

  const tenantPermission: UserTenantAccessPermission | null =
    await APIKeyAccessPermission.getApiTenantAccessPermission(
      apiKeyRow.projectId,
      apiKeyRow.id,
    );

  const held: HeldPermissions = HeldPermissionsUtil.fromRows({
    rows: tenantPermission?.permissions,
  });

  if (
    !HeldPermissionsUtil.holdsAnyOf(held, requiredPermissions, {
      projectWideOnly: true,
      labelledBlocksRefuse: true,
    })
  ) {
    res.setHeader("Cache-Control", "no-store");
    res.status(403).json({
      error: "forbidden",
      error_description: requireWrite
        ? "This API key does not have permission to manage MCP event webhooks in this project."
        : "This API key does not have permission to read MCP events in this project.",
    });
    return null;
  }

  void ApiKeyService.markUsed(apiKeyRow.id);

  return {
    projectId: apiKeyRow.projectId.toString(),
    authKind: "api-key",
  };
}

function rejectIfCrossTenantProjectRequested(data: {
  requestedProjectId: unknown;
  authenticatedProjectId: string;
  res: ExpressResponse;
}): boolean {
  if (
    data.requestedProjectId === undefined ||
    data.requestedProjectId === null ||
    data.requestedProjectId === ""
  ) {
    return false;
  }

  const candidate: string = String(data.requestedProjectId)
    .trim()
    .toLowerCase();
  if (
    candidate &&
    candidate !== data.authenticatedProjectId.trim().toLowerCase()
  ) {
    data.res.setHeader("Cache-Control", "no-store");
    data.res.status(403).json({
      error: "forbidden",
      error_description:
        "The requested projectId does not match the authenticated project.",
    });
    return true;
  }

  return false;
}

export function setupMcpEventsRoutes(
  options: SetupMcpEventsRoutesOptions,
): void {
  const {
    app,
    prefix,
    corsMiddleware,
    rateLimitMiddleware,
    readJsonBody,
    sendChallenge,
  } = options;

  const eventsEndpoint: string = `${prefix}/events`;
  const webhooksEndpoint: string = `${prefix}/webhooks`;
  const webhookItemEndpoint: string = `${prefix}/webhooks/:id`;

  const applyEventsCors: RequestHandler = (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): void => {
    eventsCorsMiddleware(req, res, next, corsMiddleware);
  };

  // --- SSE stream: GET /mcp/events -----------------------------------------
  app.get(
    eventsEndpoint,
    applyEventsCors,
    rateLimitMiddleware,
    async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      try {
        const auth: AuthenticatedEventContext | null =
          await authenticateMcpEventRequest({
            req,
            res,
            requireWrite: false,
            sendChallenge,
          });

        if (!auth) {
          return;
        }

        if (
          rejectIfCrossTenantProjectRequested({
            requestedProjectId: req.query?.["projectId"],
            authenticatedProjectId: auth.projectId,
            res,
          })
        ) {
          return;
        }

        const filterResult: ReturnType<typeof parseMcpEventFilterQuery> =
          parseMcpEventFilterQuery({
            types: req.query?.["types"],
            eventTypes: req.query?.["eventTypes"],
            serviceId: req.query?.["serviceId"],
            serviceIds: req.query?.["serviceIds"],
            repositoryId: req.query?.["repositoryId"],
            codeRepositoryId: req.query?.["codeRepositoryId"],
            codeRepositoryIds: req.query?.["codeRepositoryIds"],
          });

        if (!filterResult.valid) {
          res.status(400).json({
            error: "invalid_filter",
            error_description: filterResult.error,
          });
          return;
        }

        let closed: boolean = false;
        let unsubscribeHandle: (() => void) | null = null;
        let resumeHandle: (() => void) | null = null;
        let heartbeatTimer: ReturnType<typeof setInterval> | null = null;

        const cleanup: () => void = (): void => {
          if (closed) {
            return;
          }
          closed = true;

          if (heartbeatTimer) {
            clearInterval(heartbeatTimer);
            heartbeatTimer = null;
          }

          if (unsubscribeHandle) {
            unsubscribeHandle();
            unsubscribeHandle = null;
          }
        };

        const subscription: McpSseSubscribeResult =
          McpEventBroadcaster.registerSseSubscriber({
            projectId: auth.projectId,
            filter: filterResult.filter,
            onEvent: (event: McpClosedLoopEvent): boolean => {
              if (closed || res.writableEnded || res.destroyed) {
                cleanup();
                return false;
              }

              try {
                const frame: string = formatSseEvent(event);
                const canContinue: boolean = res.write(frame);

                if (!canContinue) {
                  res.once("drain", (): void => {
                    if (!closed && resumeHandle) {
                      resumeHandle();
                    }
                  });
                }

                return canContinue;
              } catch {
                cleanup();
                return false;
              }
            },
          });

        if (!subscription.accepted) {
          const statusCode: number =
            subscription.reason === "project_limit_reached" ? 429 : 503;
          res.status(statusCode).json({
            error: subscription.reason,
            error_description: subscription.message,
          });
          return;
        }

        unsubscribeHandle = subscription.handle.unsubscribe;
        resumeHandle = subscription.handle.resume;

        if (req.destroyed || res.writableEnded || res.destroyed) {
          cleanup();
          return;
        }

        res.status(200);
        res.setHeader("Content-Type", "text/event-stream; charset=utf-8");
        res.setHeader("Cache-Control", "no-cache, no-transform");
        res.setHeader("Connection", "keep-alive");
        res.setHeader("X-Accel-Buffering", "no");

        if (typeof res.flushHeaders === "function") {
          res.flushHeaders();
        }

        res.write(
          `${formatSseRetry(DEFAULT_SSE_RETRY_MS)}${formatSseComment("connected")}`,
        );

        const heartbeatMs: number = getSseHeartbeatIntervalMs();
        heartbeatTimer = setInterval((): void => {
          if (closed || res.writableEnded || res.destroyed) {
            cleanup();
            return;
          }

          try {
            res.write(
              formatSseComment(
                `heartbeat ${OneUptimeDate.getCurrentDate().toISOString()}`,
              ),
            );
          } catch {
            cleanup();
          }
        }, heartbeatMs);

        if (typeof heartbeatTimer.unref === "function") {
          heartbeatTimer.unref();
        }

        req.on("close", cleanup);
        res.on("close", cleanup);
        res.on("error", cleanup);
      } catch (error) {
        next(error);
      }
    },
  );

  app.options(
    eventsEndpoint,
    applyEventsCors,
    (_req: ExpressRequest, res: ExpressResponse): void => {
      res.status(200).end();
    },
  );

  // --- Webhook subscriptions: POST /mcp/webhooks ---------------------------
  app.post(
    webhooksEndpoint,
    applyEventsCors,
    rateLimitMiddleware,
    readJsonBody,
    async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      try {
        const writePolicy: WritePolicy = getEffectiveWritePolicy();
        if (writePolicy.readOnly) {
          res.setHeader("Cache-Control", "no-store");
          res.status(403).json({
            error: "read_only",
            error_description: getWritePolicyRefusal(writePolicy),
          });
          return;
        }

        const auth: AuthenticatedEventContext | null =
          await authenticateMcpEventRequest({
            req,
            res,
            requireWrite: true,
            sendChallenge,
          });

        if (!auth) {
          return;
        }

        const body: Record<string, unknown> | undefined =
          req.body && typeof req.body === "object" && !Array.isArray(req.body)
            ? (req.body as Record<string, unknown>)
            : undefined;

        if (
          body &&
          rejectIfCrossTenantProjectRequested({
            requestedProjectId: body["projectId"],
            authenticatedProjectId: auth.projectId,
            res,
          })
        ) {
          return;
        }

        const validation: ReturnType<typeof validateWebhookSubscriptionInput> =
          validateWebhookSubscriptionInput(req.body);

        if (!validation.valid) {
          res.status(400).json({
            error: "invalid_webhook_subscription",
            error_description: validation.error,
          });
          return;
        }

        try {
          const created: AgentEventWebhookSubscription =
            await McpEventBroadcaster.registerWebhookSubscription({
              projectId: auth.projectId,
              url: validation.data.url,
              ...(validation.data.secret !== undefined
                ? { secret: validation.data.secret }
                : {}),
              eventTypes: validation.data.eventTypes,
              ...(validation.data.serviceIds
                ? { serviceIds: validation.data.serviceIds }
                : {}),
              ...(validation.data.codeRepositoryIds
                ? { codeRepositoryIds: validation.data.codeRepositoryIds }
                : {}),
              enabled: validation.data.enabled,
            });

          res.setHeader("Cache-Control", "no-store");
          res.status(201).json({
            subscription: toPublicWebhookSubscription(created),
            // Returned once on creation so callers can verify X-OneUptime-Signature-256.
            secret: created.secret,
          });
        } catch (err) {
          if (
            err instanceof BadDataException ||
            err instanceof EgressGuardException
          ) {
            res.status(400).json({
              error: "invalid_webhook_url",
              error_description: err.message,
            });
            return;
          }

          logger.error(`MCP webhook registration failed: ${err}`);
          next(err);
        }
      } catch (error) {
        next(error);
      }
    },
  );

  // --- Webhook subscriptions: GET /mcp/webhooks ----------------------------
  app.get(
    webhooksEndpoint,
    applyEventsCors,
    rateLimitMiddleware,
    async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      try {
        const auth: AuthenticatedEventContext | null =
          await authenticateMcpEventRequest({
            req,
            res,
            requireWrite: false,
            sendChallenge,
          });

        if (!auth) {
          return;
        }

        if (
          rejectIfCrossTenantProjectRequested({
            requestedProjectId: req.query?.["projectId"],
            authenticatedProjectId: auth.projectId,
            res,
          })
        ) {
          return;
        }

        const subscriptions: Array<AgentEventWebhookSubscription> =
          await McpEventBroadcaster.listWebhookSubscriptions(auth.projectId);

        const publicList: Array<PublicAgentEventWebhookSubscription> =
          subscriptions.map(toPublicWebhookSubscription);

        res.setHeader("Cache-Control", "no-store");
        res.status(200).json({
          subscriptions: publicList,
          count: publicList.length,
        });
      } catch (error) {
        next(error);
      }
    },
  );

  app.options(
    webhooksEndpoint,
    applyEventsCors,
    (_req: ExpressRequest, res: ExpressResponse): void => {
      res.status(200).end();
    },
  );

  // --- Webhook subscriptions: DELETE /mcp/webhooks/:id ---------------------
  app.delete(
    webhookItemEndpoint,
    applyEventsCors,
    rateLimitMiddleware,
    async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      try {
        const writePolicy: WritePolicy = getEffectiveWritePolicy();
        if (writePolicy.readOnly || !writePolicy.allowDestructive) {
          res.setHeader("Cache-Control", "no-store");
          res.status(403).json({
            error: "read_only",
            error_description: getWritePolicyRefusal(writePolicy),
          });
          return;
        }

        const auth: AuthenticatedEventContext | null =
          await authenticateMcpEventRequest({
            req,
            res,
            requireWrite: true,
            sendChallenge,
          });

        if (!auth) {
          return;
        }

        const subscriptionId: string = (req.params?.["id"] || "").trim();
        if (!subscriptionId) {
          res.status(400).json({
            error: "invalid_subscription_id",
            error_description: "Webhook subscription id is required.",
          });
          return;
        }

        const deleted: boolean =
          await McpEventBroadcaster.deleteWebhookSubscription({
            projectId: auth.projectId,
            subscriptionId,
          });

        if (!deleted) {
          res.status(404).json({
            error: "not_found",
            error_description: "Webhook subscription not found.",
          });
          return;
        }

        res.setHeader("Cache-Control", "no-store");
        res.status(200).json({
          deleted: true,
          id: subscriptionId,
        });
      } catch (error) {
        next(error);
      }
    },
  );

  app.options(
    webhookItemEndpoint,
    applyEventsCors,
    (_req: ExpressRequest, res: ExpressResponse): void => {
      res.status(200).end();
    },
  );
}
