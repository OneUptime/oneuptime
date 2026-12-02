import {
  buildRequest,
  createMockIdentityRouter,
  MockIdentityRouter,
  RouteHandler,
} from "./IdentityRouterTestUtil";
import UserSession from "Common/Models/DatabaseModels/UserSession";
import UserMiddleware from "Common/Server/Middleware/UserAuthorization";
import UserSessionService from "Common/Server/Services/UserSessionService";
import CookieUtil from "Common/Server/Utils/Cookie";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import ObjectID from "Common/Types/ObjectID";
import NotAuthenticatedException from "Common/Types/Exception/NotAuthenticatedException";
import NotFoundException from "Common/Types/Exception/NotFoundException";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

const mockRouter: MockIdentityRouter = createMockIdentityRouter();

jest.mock("Common/Server/Utils/Express", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Express",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      getRouter: (): MockIdentityRouter => {
        return mockRouter;
      },
    },
  };
});

// Mounts routes onto mockRouter at module evaluation time.
import "../../../FeatureSet/Identity/API/UserSessions";

const USER_A: ObjectID = new ObjectID("12003000-0000-4000-8000-000000000001");
const USER_B: ObjectID = new ObjectID("12003000-0000-4000-8000-000000000002");
const SESSION_1: ObjectID = new ObjectID(
  "12003000-0000-4000-8000-000000000101",
);
const SESSION_2: ObjectID = new ObjectID(
  "12003000-0000-4000-8000-000000000102",
);
const SESSION_B: ObjectID = new ObjectID(
  "12003000-0000-4000-8000-000000000201",
);

function makeSession(data: {
  id: ObjectID;
  userId: ObjectID;
  deviceName?: string;
  deviceType?: string;
  deviceOS?: string;
  deviceBrowser?: string;
  ipAddress?: string;
  userAgent?: string;
}): UserSession {
  const session: UserSession = new UserSession();
  session._id = data.id.toString();
  session.userId = data.userId;
  if (data.deviceName !== undefined) {
    session.deviceName = data.deviceName;
  }
  if (data.deviceType !== undefined) {
    session.deviceType = data.deviceType;
  }
  if (data.deviceOS !== undefined) {
    session.deviceOS = data.deviceOS;
  }
  if (data.deviceBrowser !== undefined) {
    session.deviceBrowser = data.deviceBrowser;
  }
  if (data.ipAddress !== undefined) {
    session.ipAddress = data.ipAddress;
  }
  if (data.userAgent !== undefined) {
    session.userAgent = data.userAgent;
  }
  session.lastActiveAt = new Date("2026-12-02T10:00:00.000Z");
  session.createdAt = new Date("2026-12-01T08:00:00.000Z");
  session.isRevoked = false;
  return session;
}

function makeRes(): {
  res: ExpressResponse;
  headers: Record<string, string>;
} {
  const headers: Record<string, string> = {};
  const res: ExpressResponse = {
    setHeader: (key: string, value: string) => {
      headers[key.toLowerCase()] = value;
      return res;
    },
    status: jest.fn().mockReturnThis(),
    json: jest.fn().mockReturnThis(),
    send: jest.fn().mockReturnThis(),
  } as unknown as ExpressResponse;
  return { res, headers };
}

describe("Identity self-service /sessions endpoints (#12003)", () => {
  let sendJsonSpy: ReturnType<typeof jest.spyOn>;
  let sendErrorSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    sendJsonSpy = jest
      .spyOn(Response, "sendJsonObjectResponse")
      .mockImplementation(() => {
        // captured by spy
      });
    sendErrorSpy = jest
      .spyOn(Response, "sendErrorResponse")
      .mockImplementation(() => {
        // captured by spy
      });
    jest
      .spyOn(CookieUtil, "getRefreshTokenFromExpressRequest")
      .mockReturnValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("GET /sessions returns only the caller's active sessions, marks isCurrentSession, and sets no-cache headers", async () => {
    const handler: RouteHandler = mockRouter.match("get", "/sessions");

    jest.spyOn(UserMiddleware, "readRequestSession").mockResolvedValue({
      kind: "user",
      session: {
        userId: USER_A,
        sessionId: SESSION_1,
      },
    } as never);

    const listSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(UserSessionService, "listActiveSessionsOfUser")
      .mockResolvedValue([
        makeSession({
          id: SESSION_1,
          userId: USER_A,
          deviceName: "Chrome 130 on macOS",
          deviceType: "desktop",
          deviceOS: "macOS",
          deviceBrowser: "Chrome 130",
          ipAddress: "203.0.113.10",
        }),
        makeSession({
          id: SESSION_2,
          userId: USER_A,
          deviceName: "Safari on iOS",
          deviceType: "mobile",
          deviceOS: "iOS",
          deviceBrowser: "Safari",
          ipAddress: "198.51.100.42",
        }),
      ]);

    const req: ExpressRequest = buildRequest({
      method: "GET",
      path: "/sessions",
    });
    const { res, headers } = makeRes();
    const next: NextFunction = jest.fn();

    await handler(req, res, next);

    expect(next).not.toHaveBeenCalled();
    expect(listSpy).toHaveBeenCalledWith(USER_A);
    expect(headers["cache-control"]).toContain("no-store");
    expect(sendJsonSpy).toHaveBeenCalledTimes(1);

    const payload: JSONObject = sendJsonSpy.mock.calls[0]![2] as JSONObject;
    const sessions: JSONArray = payload["sessions"] as JSONArray;
    expect(sessions).toHaveLength(2);
    expect(sessions[0]).toMatchObject({
      id: SESSION_1.toString(),
      deviceName: "Chrome 130 on macOS",
      deviceType: "desktop",
      isCurrentSession: true,
    });
    expect(sessions[1]).toMatchObject({
      id: SESSION_2.toString(),
      deviceType: "mobile",
      isCurrentSession: false,
    });
  });

  it("GET /sessions rejects unauthenticated requests with NotAuthenticatedException", async () => {
    const handler: RouteHandler = mockRouter.match("get", "/sessions");
    jest
      .spyOn(UserMiddleware, "readRequestSession")
      .mockResolvedValue({ kind: "none" } as never);

    const req: ExpressRequest = buildRequest({
      method: "GET",
      path: "/sessions",
    });
    const { res } = makeRes();
    const next: ReturnType<typeof jest.fn> = jest.fn();

    await handler(req, res, next as unknown as NextFunction);

    expect(next).toHaveBeenCalledTimes(1);
    expect(next.mock.calls[0]![0]).toBeInstanceOf(NotAuthenticatedException);
  });

  it("POST /sessions/:id/revoke revokes only a session owned by the caller and returns 404 for another user's session", async () => {
    const handler: RouteHandler = mockRouter.match(
      "post",
      "/sessions/:id/revoke",
    );

    jest.spyOn(UserMiddleware, "readRequestSession").mockResolvedValue({
      kind: "user",
      session: {
        userId: USER_A,
        sessionId: SESSION_1,
      },
    } as never);

    const revokeSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(UserSessionService, "revokeLiveSessionOfUser")
      .mockImplementation(
        async (data: {
          userId: ObjectID;
          sessionId: ObjectID;
        }): Promise<boolean> => {
          if (
            data.userId.toString() === USER_A.toString() &&
            data.sessionId.toString() === SESSION_2.toString()
          ) {
            return true;
          }
          return false;
        },
      );

    // Own session succeeds.
    const ownReq: ExpressRequest = buildRequest({
      method: "POST",
      path: `/sessions/${SESSION_2.toString()}/revoke`,
    });
    ownReq.params = { id: SESSION_2.toString() };
    const ownNext: ReturnType<typeof jest.fn> = jest.fn();
    await handler(ownReq, makeRes().res, ownNext as unknown as NextFunction);

    expect(ownNext).not.toHaveBeenCalled();
    expect(revokeSpy).toHaveBeenCalledWith(
      { userId: USER_A, sessionId: SESSION_2 },
      expect.objectContaining({ cause: "SignedOut" }),
    );
    expect(sendJsonSpy).toHaveBeenCalledWith(
      ownReq,
      expect.anything(),
      expect.objectContaining({
        revoked: true,
        isCurrentSession: false,
      }),
    );

    // Another user's session is strictly rejected with NotFoundException.
    const foreignReq: ExpressRequest = buildRequest({
      method: "POST",
      path: `/sessions/${SESSION_B.toString()}/revoke`,
    });
    foreignReq.params = { id: SESSION_B.toString() };
    const foreignNext: ReturnType<typeof jest.fn> = jest.fn();
    await handler(
      foreignReq,
      makeRes().res,
      foreignNext as unknown as NextFunction,
    );

    expect(foreignNext).not.toHaveBeenCalled();
    expect(sendErrorSpy).toHaveBeenCalledTimes(1);
    expect(sendErrorSpy.mock.calls[0]![2]).toBeInstanceOf(NotFoundException);
    expect(revokeSpy).toHaveBeenLastCalledWith(
      { userId: USER_A, sessionId: SESSION_B },
      expect.anything(),
    );
  });

  it("POST /sessions/revoke-others revokes every other session of the caller while preserving the current session", async () => {
    const handler: RouteHandler = mockRouter.match(
      "post",
      "/sessions/revoke-others",
    );

    jest.spyOn(UserMiddleware, "readRequestSession").mockResolvedValue({
      kind: "user",
      session: {
        userId: USER_A,
        sessionId: SESSION_1,
      },
    } as never);

    const revokeOthersSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(UserSessionService, "revokeOtherSessionsOfUser")
      .mockResolvedValue(3);

    const req: ExpressRequest = buildRequest({
      method: "POST",
      path: "/sessions/revoke-others",
    });
    const next: ReturnType<typeof jest.fn> = jest.fn();
    await handler(req, makeRes().res, next as unknown as NextFunction);

    expect(next).not.toHaveBeenCalled();
    expect(revokeOthersSpy).toHaveBeenCalledWith(
      { userId: USER_A, exceptSessionId: SESSION_1 },
      expect.objectContaining({
        cause: "SignedOut",
      }),
    );
    expect(sendJsonSpy).toHaveBeenCalledWith(
      req,
      expect.anything(),
      expect.objectContaining({ revokedCount: 3 }),
    );

    // Ensure USER_B was never referenced.
    expect(revokeOthersSpy.mock.calls[0]![0].userId.toString()).not.toBe(
      USER_B.toString(),
    );
  });
});
