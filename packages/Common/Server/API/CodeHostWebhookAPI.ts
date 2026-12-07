import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  OneUptimeRequest,
} from "../Utils/Express";
import Response from "../Utils/Response";
import logger, { getLogAttributesFromRequest } from "../Utils/Logger";
import CodeHostWebhookHandler, {
  CodeHostWebhookHandlingResult,
  CodeHostWebhookProvider,
  CodeHostWebhookVerificationResult,
} from "../Utils/CodeRepository/CodeHost/CodeHostWebhookHandler";
import CodeRepositoryType from "../../Types/CodeRepository/CodeRepositoryType";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";

/*
 * Webhook endpoints for non-GitHub code hosts: GitLab, Forgejo, and Gitea.
 *
 *   POST /gitlab/webhook
 *   POST /gitlab/webhook/:codeRepositoryId
 *   POST /forgejo/webhook
 *   POST /forgejo/webhook/:codeRepositoryId
 *   POST /gitea/webhook
 *   POST /gitea/webhook/:codeRepositoryId
 *
 * Each delivery is verified against the repository's encrypted `secretToken`
 * (X-Gitlab-Token for GitLab; HMAC-SHA256 over the exact captured rawBody for
 * Forgejo/Gitea) and fails closed whenever no secret is configured or the
 * raw body was not captured.
 */
export default class CodeHostWebhookAPI {
  public router!: ExpressRouter;

  public constructor() {
    this.router = Express.getRouter();

    this.router.post(
      "/gitlab/webhook",
      async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
        await CodeHostWebhookAPI.handleRequest({
          req,
          res,
          provider: CodeRepositoryType.GitLab,
          hostLabel: "GitLab",
        });
      },
    );

    this.router.post(
      "/gitlab/webhook/:codeRepositoryId",
      async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
        await CodeHostWebhookAPI.handleRequest({
          req,
          res,
          provider: CodeRepositoryType.GitLab,
          hostLabel: "GitLab",
          codeRepositoryId: req.params["codeRepositoryId"],
        });
      },
    );

    this.router.post(
      "/forgejo/webhook",
      async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
        await CodeHostWebhookAPI.handleRequest({
          req,
          res,
          provider: CodeRepositoryType.Forgejo,
          hostLabel: "Forgejo",
        });
      },
    );

    this.router.post(
      "/forgejo/webhook/:codeRepositoryId",
      async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
        await CodeHostWebhookAPI.handleRequest({
          req,
          res,
          provider: CodeRepositoryType.Forgejo,
          hostLabel: "Forgejo",
          codeRepositoryId: req.params["codeRepositoryId"],
        });
      },
    );

    this.router.post(
      "/gitea/webhook",
      async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
        await CodeHostWebhookAPI.handleRequest({
          req,
          res,
          provider: CodeRepositoryType.Forgejo,
          hostLabel: "Gitea",
        });
      },
    );

    this.router.post(
      "/gitea/webhook/:codeRepositoryId",
      async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
        await CodeHostWebhookAPI.handleRequest({
          req,
          res,
          provider: CodeRepositoryType.Forgejo,
          hostLabel: "Gitea",
          codeRepositoryId: req.params["codeRepositoryId"],
        });
      },
    );
  }

  public getRouter(): ExpressRouter {
    return this.router;
  }

  private static async handleRequest(data: {
    req: ExpressRequest;
    res: ExpressResponse;
    provider: CodeHostWebhookProvider;
    hostLabel: "GitLab" | "Forgejo" | "Gitea";
    codeRepositoryId?: string | undefined;
  }): Promise<void> {
    const { req, res, provider, hostLabel, codeRepositoryId } = data;

    try {
      const payload: JSONObject =
        req.body && typeof req.body === "object" && !Array.isArray(req.body)
          ? (req.body as JSONObject)
          : {};
      const rawBody: string | undefined = (req as OneUptimeRequest).rawBody;

      const verification: CodeHostWebhookVerificationResult =
        await CodeHostWebhookHandler.verifyAndResolveRepository({
          provider,
          codeRepositoryId,
          headers: req.headers,
          rawBody,
          payload,
        });

      if (!verification.ok) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(verification.errorMessage),
        );
      }

      logger.debug(
        `Received verified ${hostLabel} webhook for repository ${verification.codeRepository.id?.toString()}.`,
        getLogAttributesFromRequest(req as OneUptimeRequest),
      );

      const result: CodeHostWebhookHandlingResult =
        await CodeHostWebhookHandler.handleRawWebhook({
          provider,
          hostLabel,
          headers: req.headers,
          payload,
          codeRepository: verification.codeRepository,
        });

      return Response.sendJsonObjectResponse(req, res, {
        success: true,
        message: "Webhook received",
        handled: result.handled,
        outcome: result.outcome,
      } as JSONObject);
    } catch (error) {
      logger.error(
        `${hostLabel} Webhook Error:`,
        getLogAttributesFromRequest(req as OneUptimeRequest),
      );
      logger.error(error, getLogAttributesFromRequest(req as OneUptimeRequest));

      return Response.sendErrorResponse(
        req,
        res,
        error instanceof Error
          ? new BadDataException(error.message)
          : new BadDataException(
              `The ${hostLabel} webhook could not be handled.`,
            ),
      );
    }
  }
}
