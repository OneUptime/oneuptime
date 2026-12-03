import UserSession from "Common/Models/DatabaseModels/UserSession";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import UserSessionService from "Common/Server/Services/UserSessionService";
import CookieUtil from "Common/Server/Utils/Cookie";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import RequestOriginUtil from "Common/Server/Utils/RequestOrigin/RequestOriginUtil";
import UserAgentDevice, {
  DeviceDetails,
} from "Common/Server/Utils/RequestOrigin/UserAgentDevice";
import Response from "Common/Server/Utils/Response";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import NotAuthenticatedException from "Common/Types/Exception/NotAuthenticatedException";
import NotFoundException from "Common/Types/Exception/NotFoundException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { SessionEndCause } from "Common/Types/UserSession/SessionEndCause";

/*
 * Self-service Active Sessions API for the signed-in user (#12003).
 *
 * The generic /user-session CRUD endpoint intentionally stays unmounted
 * (Common/Models/DatabaseModels/UserSession.ts) so no master key or CRUD query
 * can dump everyone's sessions or delete rows without revocation hooks. These
 * three routes are strictly scoped to the authenticated caller's own userId
 * resolved via UserMiddleware.readRequestSession:
 *
 *   GET  /api/identity/sessions
 *   POST /api/identity/sessions/:id/revoke
 *   POST /api/identity/sessions/revoke-others
 */

const router: ExpressRouter = Express.getRouter();

interface AuthenticatedSessionCaller {
  userId: ObjectID;
  currentSessionId: string | null;
}

const resolveAuthenticatedCaller: (
  req: ExpressRequest,
) => Promise<AuthenticatedSessionCaller> = async (
  req: ExpressRequest,
): Promise<AuthenticatedSessionCaller> => {
  const requestSession: RequestSession =
    await UserMiddleware.readRequestSession(req);

  if (requestSession.kind === "blocked") {
    throw new NotAuthenticatedException(
      "Your account has been blocked. Please contact your administrator.",
    );
  }

  if (requestSession.kind !== "user" || !requestSession.session.userId) {
    throw new NotAuthenticatedException(
      "Please sign in to manage your active sessions.",
    );
  }

  const userId: ObjectID = new ObjectID(
    requestSession.session.userId.toString(),
  );
  let currentSessionId: string | null =
    requestSession.session.sessionId?.toString() || null;

  /*
   * Fallback for tokens without an embedded sessionId: derive from the
   * request's refresh token cookie only when it belongs to this same user.
   */
  if (!currentSessionId) {
    const refreshToken: string | undefined =
      CookieUtil.getRefreshTokenFromExpressRequest(req);

    if (refreshToken) {
      const refreshSession: UserSession | null =
        await UserSessionService.findActiveSessionByRefreshToken(refreshToken);

      if (
        refreshSession?.id &&
        refreshSession.userId &&
        refreshSession.userId.toString().toLowerCase() ===
          userId.toString().toLowerCase()
      ) {
        currentSessionId = refreshSession.id.toString();
      }
    }
  }

  return {
    userId: userId,
    currentSessionId: currentSessionId,
  };
};

const toPublicSessionJson: (
  session: UserSession,
  currentSessionId: string | null,
) => JSONObject = (
  session: UserSession,
  currentSessionId: string | null,
): JSONObject => {
  const sessionId: string = session.id!.toString();
  const parsed: DeviceDetails = session.userAgent
    ? UserAgentDevice.read({ userAgent: session.userAgent })
    : {};

  const parsedBrowser: string | null = parsed.browser
    ? parsed.browserVersion
      ? `${parsed.browser} ${parsed.browserVersion}`
      : parsed.browser
    : parsed.program || null;

  const isCurrentSession: boolean = Boolean(
    currentSessionId &&
      sessionId.toLowerCase() === currentSessionId.toLowerCase(),
  );

  return {
    id: sessionId,
    deviceName: session.deviceName || null,
    deviceType:
      session.deviceType ||
      (parsed.deviceKind ? parsed.deviceKind.toLowerCase() : null),
    deviceOS: session.deviceOS || parsed.operatingSystem || null,
    deviceBrowser: session.deviceBrowser || parsedBrowser,
    ipAddress: session.ipAddress || null,
    lastActiveAt: session.lastActiveAt
      ? new Date(session.lastActiveAt).toISOString()
      : null,
    createdAt: session.createdAt
      ? new Date(session.createdAt).toISOString()
      : null,
    isCurrentSession: isCurrentSession,
  };
};

router.get(
  "/sessions",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      Response.setNoCacheHeaders(res);

      const caller: AuthenticatedSessionCaller =
        await resolveAuthenticatedCaller(req);

      const activeSessions: Array<UserSession> =
        await UserSessionService.listActiveSessionsOfUser(caller.userId);

      const sessions: Array<JSONObject> = activeSessions
        .filter((session: UserSession): boolean => {
          return Boolean(session.id);
        })
        .map((session: UserSession): JSONObject => {
          return toPublicSessionJson(session, caller.currentSessionId);
        })
        .sort((first: JSONObject, second: JSONObject): number => {
          if (first["isCurrentSession"] !== second["isCurrentSession"]) {
            return first["isCurrentSession"] ? -1 : 1;
          }

          const firstTime: number = Date.parse(
            String(first["lastActiveAt"] || first["createdAt"] || ""),
          );
          const secondTime: number = Date.parse(
            String(second["lastActiveAt"] || second["createdAt"] || ""),
          );

          return (
            (Number.isFinite(secondTime) ? secondTime : 0) -
            (Number.isFinite(firstTime) ? firstTime : 0)
          );
        });

      return Response.sendJsonObjectResponse(req, res, {
        sessions: sessions,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/sessions/revoke-others",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      Response.setNoCacheHeaders(res);

      const caller: AuthenticatedSessionCaller =
        await resolveAuthenticatedCaller(req);

      if (!caller.currentSessionId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadRequestException(
            "Your current session could not be identified.",
          ),
        );
      }

      const revokedCount: number =
        await UserSessionService.revokeOtherSessionsOfUser(
          {
            userId: caller.userId,
            exceptSessionId: new ObjectID(caller.currentSessionId),
          },
          {
            cause: SessionEndCause.SignedOut,
            requestOrigin: RequestOriginUtil.fromRequest(req),
          },
        );

      return Response.sendJsonObjectResponse(req, res, {
        revokedCount: revokedCount,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/sessions/:id/revoke",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      Response.setNoCacheHeaders(res);

      const caller: AuthenticatedSessionCaller =
        await resolveAuthenticatedCaller(req);

      const rawSessionId: unknown = req.params["id"];

      if (
        typeof rawSessionId !== "string" ||
        !ObjectID.isValidUUID(rawSessionId)
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadRequestException("The session ID is not valid."),
        );
      }

      const targetSessionId: ObjectID = new ObjectID(rawSessionId);

      const wasRevoked: boolean =
        await UserSessionService.revokeLiveSessionOfUser(
          {
            userId: caller.userId,
            sessionId: targetSessionId,
          },
          {
            cause: SessionEndCause.SignedOut,
            requestOrigin: RequestOriginUtil.fromRequest(req),
          },
        );

      if (!wasRevoked) {
        return Response.sendErrorResponse(
          req,
          res,
          new NotFoundException(
            "This session was not found or has already ended.",
          ),
        );
      }

      const isCurrentSession: boolean = Boolean(
        caller.currentSessionId &&
          targetSessionId.toString().toLowerCase() ===
            caller.currentSessionId.toLowerCase(),
      );

      return Response.sendJsonObjectResponse(req, res, {
        revoked: true,
        isCurrentSession: isCurrentSession,
      });
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
