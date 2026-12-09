import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
} from "../Utils/Express";
import Response from "../Utils/Response";
import logger, { getLogAttributesFromRequest } from "../Utils/Logger";
import { JSONObject } from "../../Types/JSON";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import Exception from "../../Types/Exception/Exception";
import ObjectID from "../../Types/ObjectID";
import { AppApiClientUrl } from "../EnvironmentConfig";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";
import WorkspaceProjectAuthToken, {
  MatrixMiscData,
  MatrixRoomVisibility,
} from "../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import Project from "../../Models/DatabaseModels/Project";
import User from "../../Models/DatabaseModels/User";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { WorkspacePayloadMarkdown } from "../../Types/Workspace/WorkspaceMessagePayload";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../Utils/Markdown/FeedMarkdown";
import UserMiddleware from "../Middleware/UserAuthorization";
import CommonAPI from "./CommonAPI";
import ConnectCallback, {
  ConnectCallbackFinish,
  ConnectCallbackRefusal,
} from "./ConnectCallback";
import WorkspaceOAuthCallbackAccess from "./WorkspaceOAuthCallbackAccess";
import ConnectCallbackUtil, {
  CONNECT_START_PAGE_QUERY_PARAM,
  ConnectCallbackError,
  ConnectProvider,
} from "../../Types/Workspace/ConnectCallback";
import GlobalCache from "../Infrastructure/GlobalCache";
import ProjectService from "../Services/ProjectService";
import UserService from "../Services/UserService";
import WorkspaceProjectAuthTokenService from "../Services/WorkspaceProjectAuthTokenService";
import WorkspaceUserAuthTokenService from "../Services/WorkspaceUserAuthTokenService";
import ProductBrandingText from "../Utils/ProductBrandingText";
import WorkspaceOAuthState, {
  WorkspaceOAuthFlow,
  WorkspaceOAuthStateRecord,
} from "../Utils/Workspace/WorkspaceOAuthState";
import MatrixUtil, {
  MatrixWhoAmIResult,
} from "../Utils/Workspace/Matrix/Matrix";
import MatrixConnection from "../Utils/Workspace/Matrix/MatrixConnection";
import MatrixActions, {
  MatrixAppserviceEvent,
  MatrixTransactionOutcome,
} from "../Utils/Workspace/Matrix/MatrixActions";

const CONNECT_PERMISSION_MESSAGE: string =
  "You do not have permission to connect this project to Matrix. Ask a Project Admin to connect it.";

const NOT_CONNECTED_MESSAGE: string =
  "Matrix is not connected to this project. A Project Admin connects it under Project Settings > Workspace > Matrix.";

const SIGN_IN_LINKS_PER_WINDOW: number = 5;
const SIGN_IN_LINK_WINDOW_IN_SECONDS: number = 15 * 60;
const SIGN_IN_LINK_LIMIT_NAMESPACE: string = "matrix-sign-in-link";

export default class MatrixAPI {
  public getRouter(): ExpressRouter {
    const router: ExpressRouter = Express.getRouter();

    /*
     * Tests a Matrix homeserver URL + bot access token via
     * GET /_matrix/client/v3/account/whoami and /joined_rooms without saving.
     */
    router.post(
      "/matrix/test",
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse) => {
        try {
          const databaseProps: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          CommonAPI.assertAuthenticatedProjectMember(databaseProps);

          CommonAPI.assertPermittedInProject({
            databaseProps: databaseProps,
            allowedPermissions:
              WorkspaceOAuthState.MANAGE_CONNECTION_PERMISSIONS,
            errorMessage: CONNECT_PERMISSION_MESSAGE,
          });

          const body: JSONObject = (req.body || {}) as JSONObject;
          const homeserverUrl: string = MatrixConnection.normalizeHomeserverUrl(
            body["homeserverUrl"],
          );
          const accessToken: string = MatrixConnection.normalizeAccessToken(
            body["accessToken"],
          );

          const bot: MatrixWhoAmIResult = await MatrixUtil.whoAmI({
            homeserverUrl: homeserverUrl,
            accessToken: accessToken,
          });

          const roomIds: Array<string> = await MatrixUtil.getJoinedRoomIds({
            homeserverUrl: homeserverUrl,
            accessToken: accessToken,
          });

          return Response.sendJsonObjectResponse(req, res, {
            homeserverUrl: homeserverUrl,
            botUserId: bot.userId,
            botDisplayName: bot.displayName || "",
            roomCount: roomIds.length,
          });
        } catch (err) {
          return Response.sendErrorResponse(req, res, err as Exception);
        }
      },
    );

    /*
     * Connects (or reconnects) a project to a Matrix homeserver.
     * Verifies credentials live via /account/whoami before persisting the
     * encrypted connection payload in WorkspaceProjectAuthToken.authToken and
     * public non-secret metadata in miscData.
     */
    router.post(
      "/matrix/connect",
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse) => {
        try {
          const databaseProps: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(databaseProps);

          CommonAPI.assertPermittedInProject({
            databaseProps: databaseProps,
            allowedPermissions:
              WorkspaceOAuthState.MANAGE_CONNECTION_PERMISSIONS,
            errorMessage: CONNECT_PERMISSION_MESSAGE,
          });

          const body: JSONObject = (req.body || {}) as JSONObject;
          const homeserverUrl: string = MatrixConnection.normalizeHomeserverUrl(
            body["homeserverUrl"],
          );
          const accessToken: string = MatrixConnection.normalizeAccessToken(
            body["accessToken"],
          );
          const appserviceHsToken: string | undefined =
            MatrixConnection.normalizeAppserviceHsToken(
              body["appserviceHsToken"],
            );
          const defaultRoomVisibility: MatrixRoomVisibility =
            MatrixConnection.normalizeDefaultRoomVisibility(
              body["defaultRoomVisibility"],
            );
          const webClientUrl: string | undefined =
            MatrixConnection.normalizeWebClientUrl(body["webClientUrl"]);

          const bot: MatrixWhoAmIResult = await MatrixUtil.whoAmI({
            homeserverUrl: homeserverUrl,
            accessToken: accessToken,
          });

          const miscData: MatrixMiscData = {
            homeserverUrl: homeserverUrl,
            botUserId: bot.userId,
            ...(bot.displayName ? { botDisplayName: bot.displayName } : {}),
            defaultRoomVisibility: defaultRoomVisibility,
            ...(webClientUrl ? { webClientUrl: webClientUrl } : {}),
            appserviceConfigured: Boolean(appserviceHsToken),
          };

          const existing: WorkspaceProjectAuthToken | null =
            await WorkspaceProjectAuthTokenService.getProjectAuth({
              projectId: projectId,
              workspaceType: WorkspaceType.Matrix,
            });

          const workspaceProjectId: string =
            existing?.workspaceProjectId || homeserverUrl;

          await WorkspaceProjectAuthTokenService.refreshAuthToken({
            projectId: projectId,
            workspaceType: WorkspaceType.Matrix,
            authToken: MatrixConnection.toAuthToken({
              homeserverUrl: homeserverUrl,
              accessToken: accessToken,
              botUserId: bot.userId,
              defaultRoomVisibility: defaultRoomVisibility,
              ...(appserviceHsToken
                ? { appserviceHsToken: appserviceHsToken }
                : {}),
              ...(webClientUrl ? { webClientUrl: webClientUrl } : {}),
            }),
            workspaceProjectId: workspaceProjectId,
            miscData: miscData,
            isConnecting: true,
          });

          return Response.sendJsonObjectResponse(req, res, {
            homeserverUrl: homeserverUrl,
            botUserId: bot.userId,
            botDisplayName: bot.displayName || "",
            defaultRoomVisibility: defaultRoomVisibility,
            webClientUrl: webClientUrl || "",
            appserviceConfigured: Boolean(appserviceHsToken),
          });
        } catch (err) {
          return Response.sendErrorResponse(req, res, err as Exception);
        }
      },
    );

    /*
     * Sends a browser-bound, single-use verification link via Matrix DM to
     * prove the signed-in OneUptime member owns the Matrix user ID they typed.
     */
    router.post(
      "/matrix/sign-in-link",
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse) => {
        try {
          const databaseProps: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(databaseProps);
          const userId: ObjectID = databaseProps.userId!;

          const projectAuth: WorkspaceProjectAuthToken | null =
            await WorkspaceProjectAuthTokenService.getProjectAuth({
              projectId: projectId,
              workspaceType: WorkspaceType.Matrix,
            });

          if (!projectAuth || !projectAuth.authToken) {
            throw new BadDataException(NOT_CONNECTED_MESSAGE);
          }

          const body: JSONObject = (req.body || {}) as JSONObject;
          const matrixUserId: string = MatrixConnection.assertMatrixUserId(
            body["matrixUserId"],
            "account",
          );

          const miscData: MatrixMiscData | undefined = projectAuth.miscData as
            | MatrixMiscData
            | undefined;

          if (miscData?.botUserId && matrixUserId === miscData.botUserId) {
            throw new BadDataException(
              "That is the project's Matrix bot account. Enter your own Matrix user ID.",
            );
          }

          await MatrixAPI.assertMaySendSignInLink(userId);

          const displayName: string =
            (await MatrixUtil.getUsernameFromUserId({
              authToken: projectAuth.authToken,
              userId: matrixUserId,
              projectId: projectId,
            })) || MatrixConnection.extractLocalpart(matrixUserId);

          const { state } = await WorkspaceOAuthState.create({
            req,
            res,
            flow: WorkspaceOAuthFlow.MatrixUserSignIn,
            projectId: projectId,
            userId: userId,
            startPage: ConnectCallbackUtil.readStartPage(
              req.query[CONNECT_START_PAGE_QUERY_PARAM],
            ),
            payload: {
              matrixUserId: matrixUserId,
              matrixDisplayName: displayName,
              workspaceProjectId: projectAuth.workspaceProjectId || "",
            },
          });

          await MatrixUtil.sendDirectMessageToUser({
            authToken: projectAuth.authToken,
            workspaceUserId: matrixUserId,
            messageBlocks: [
              await MatrixAPI.getSignInLinkMessage({
                projectId: projectId,
                userId: userId,
                link: `${AppApiClientUrl.toString()}/matrix/auth/user?state=${encodeURIComponent(state)}`,
              }),
            ],
          });

          return Response.sendJsonObjectResponse(req, res, {
            matrixUserId: matrixUserId,
            displayName: displayName,
          });
        } catch (err) {
          return Response.sendErrorResponse(req, res, err as Exception);
        }
      },
    );

    /*
     * Completes linking a Matrix user account once the browser-bound state from
     * the DM verification link is spent.
     */
    router.get(
      "/matrix/auth/user",
      ConnectCallback.route({
        provider: ConnectProvider.Matrix,
        spendState: (
          req: ExpressRequest,
        ): Promise<WorkspaceOAuthStateRecord | null> => {
          return WorkspaceOAuthState.consume({
            req: req,
            state: req.query["state"]?.toString(),
            flows: [WorkspaceOAuthFlow.MatrixUserSignIn],
          });
        },
        askAgain: (record: WorkspaceOAuthStateRecord): Promise<void> => {
          return WorkspaceOAuthCallbackAccess.assertStartedByIsMember({
            record: record,
          });
        },
        refusedAs: ConnectCallbackError.NotAMember,
        finish: async (data: ConnectCallbackFinish): Promise<void> => {
          const { req, record } = data;

          const providerError: ConnectCallbackRefusal | null =
            ConnectCallback.refusalOfProviderError(req);

          if (providerError) {
            throw providerError;
          }

          const matrixUserId: unknown = record.payload?.["matrixUserId"];
          const matrixDisplayName: unknown =
            record.payload?.["matrixDisplayName"];
          const expectedWorkspaceProjectId: unknown =
            record.payload?.["workspaceProjectId"];

          if (!MatrixConnection.isMatrixUserId(matrixUserId)) {
            throw new ConnectCallbackRefusal(
              ConnectCallbackError.CouldNotFinish,
              "The Matrix sign-in link named no Matrix user ID.",
            );
          }

          const projectAuth: WorkspaceProjectAuthToken | null =
            await WorkspaceProjectAuthTokenService.findOneBy({
              query: {
                projectId: record.projectId,
                workspaceType: WorkspaceType.Matrix,
              },
              select: {
                _id: true,
                workspaceProjectId: true,
              },
              props: {
                isRoot: true,
              },
            });

          if (
            !projectAuth ||
            projectAuth.workspaceProjectId !== expectedWorkspaceProjectId
          ) {
            throw new ConnectCallbackRefusal(
              ConnectCallbackError.MatrixNotConnected,
              "The project is no longer connected to the Matrix homeserver the link was sent from.",
            );
          }

          await WorkspaceUserAuthTokenService.refreshAuthToken({
            projectId: record.projectId,
            userId: record.userId,
            workspaceType: WorkspaceType.Matrix,
            authToken: "",
            workspaceUserId: matrixUserId,
            miscData: {
              userId: matrixUserId,
              displayName:
                typeof matrixDisplayName === "string" ? matrixDisplayName : "",
            },
          });

          logger.debug(
            "Connected a Matrix account.",
            getLogAttributesFromRequest(req as any),
          );

          data.backToPage();
        },
      }),
    );

    /*
     * Matrix Application Service (Appservice) inbound transaction endpoints.
     * Supports both the standard Synapse / Dendrite / Conduit path
     * (`/_matrix/app/v1/transactions/:txnId`) and `/transactions/:txnId`
     * so operators can set `url: https://oneuptime.internal/api/matrix/appservice/<projectId>`.
     */
    router.put(
      "/matrix/appservice/:projectId/_matrix/app/v1/transactions/:txnId",
      MatrixAPI.handleAppserviceTransaction,
    );

    router.put(
      "/matrix/appservice/:projectId/transactions/:txnId",
      MatrixAPI.handleAppserviceTransaction,
    );

    return router;
  }

  public static extractHsTokenFromRequest(
    req: ExpressRequest,
  ): string | undefined {
    const authHeader: string | undefined =
      typeof req.headers?.authorization === "string"
        ? req.headers.authorization
        : undefined;

    if (authHeader && authHeader.toLowerCase().startsWith("bearer ")) {
      const token: string = authHeader.substring(7).trim();

      if (token) {
        return token;
      }
    }

    const queryToken: unknown = req.query?.["access_token"];

    if (typeof queryToken === "string" && queryToken.trim()) {
      return queryToken.trim();
    }

    return undefined;
  }

  /*
   * A transaction of events the homeserver PUTs to the Appservice, checked
   * against the project's hs_token (MatrixActions). It is no connect
   * callback: the homeserver reads its answer, so it answers for itself, in
   * Matrix's own form when the hs_token is not the project's. It is kept out
   * of the routes in getRouter, where everything after a connect callback's
   * registration, up to the next one, is read as that callback's own
   * (Tests/Server/API/ConnectCallbacksAskAgain).
   */
  private static async handleAppserviceTransaction(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    try {
      const rawProjectId: string = req.params["projectId"] || "";
      const txnId: string = req.params["txnId"] || "";

      if (!rawProjectId || !txnId) {
        throw new BadDataException(
          "Project ID and transaction ID are required.",
        );
      }

      let projectId: ObjectID;

      try {
        projectId = new ObjectID(rawProjectId);
      } catch {
        throw new BadDataException("Invalid project ID.");
      }

      const providedHsToken: string | undefined =
        MatrixAPI.extractHsTokenFromRequest(req);
      const body: JSONObject = (req.body || {}) as JSONObject;
      const rawEvents: unknown = body["events"];
      const events: Array<MatrixAppserviceEvent> = Array.isArray(rawEvents)
        ? (rawEvents as Array<MatrixAppserviceEvent>)
        : [];

      const outcome: MatrixTransactionOutcome =
        await MatrixActions.handleTransaction({
          projectId: projectId,
          txnId: txnId,
          providedHsToken: providedHsToken,
          events: events,
        });

      res.status(200).json({
        processed: outcome.processedEvents,
        executed: outcome.executedCommands,
        duplicate: outcome.duplicate,
      });
    } catch (err) {
      if (err instanceof NotAuthorizedException) {
        res.status(401).json({
          errcode: "M_UNKNOWN_TOKEN",
          error: err.message,
        });
        return;
      }

      return Response.sendErrorResponse(req, res, err as Exception);
    }
  }

  private static async assertMaySendSignInLink(
    userId: ObjectID,
  ): Promise<void> {
    const key: string = userId.toString();

    try {
      const raw: string | null = await GlobalCache.getString(
        SIGN_IN_LINK_LIMIT_NAMESPACE,
        key,
      );
      const count: number = raw ? Number.parseInt(raw, 10) : 0;

      if (Number.isFinite(count) && count >= SIGN_IN_LINKS_PER_WINDOW) {
        throw new BadDataException(
          "Too many Matrix verification links were sent recently. Wait a few minutes before trying again.",
        );
      }

      await GlobalCache.setString(
        SIGN_IN_LINK_LIMIT_NAMESPACE,
        key,
        String((Number.isFinite(count) ? count : 0) + 1),
        {
          expiresInSeconds: SIGN_IN_LINK_WINDOW_IN_SECONDS,
        },
      );
    } catch (err) {
      if (err instanceof BadDataException) {
        throw err;
      }
    }
  }

  private static async getSignInLinkMessage(data: {
    projectId: ObjectID;
    userId: ObjectID;
    link: string;
  }): Promise<WorkspacePayloadMarkdown> {
    const productName: string = ProductBrandingText.getProductName();
    let projectName: string = "your project";
    let userName: string = "a team member";

    try {
      const project: Project | null = await ProjectService.findOneById({
        id: data.projectId,
        select: { name: true },
        props: { isRoot: true },
      });

      if (project?.name) {
        projectName = project.name;
      }
    } catch {
      // Fall back to generic label.
    }

    try {
      const user: User | null = await UserService.findOneById({
        id: data.userId,
        select: { name: true, email: true },
        props: { isRoot: true },
      });

      if (user?.name?.toString()) {
        userName = user.name.toString();
      } else if (user?.email?.toString()) {
        userName = user.email.toString();
      }
    } catch {
      // Fall back to generic label.
    }

    const connectLink: MarkdownText = FeedMarkdown.link(
      "Connect your Matrix account",
      data.link,
    );

    return {
      _type: "WorkspacePayloadMarkdown",
      text: mdText`${userName} asked to link this Matrix account to ${productName} for project ${projectName}.\n\n${connectLink}\n\nOpen this link in the same browser you requested it from. If you did not request this, you can safely ignore this message.`.toString(),
    };
  }
}
