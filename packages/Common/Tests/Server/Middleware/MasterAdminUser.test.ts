import { readMasterAdminUserId } from "../../../Server/Middleware/MasterAdminUser";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import CookieUtil from "../../../Server/Utils/Cookie";
import { ExpressRequest } from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import Email from "../../../Types/Email";
import JsonWebTokenPurpose from "../../../Types/JsonWebTokenPurpose";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import SsoProviderType from "../../../Types/SSO/SsoProviderType";
import Timezone from "../../../Types/Timezone";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";
import jwt from "jsonwebtoken";

jest.mock("../../../Server/Utils/Logger");

function makeSessionToken(data: {
  userId: ObjectID;
  expiresInSeconds?: number;
  isMasterAdmin?: boolean;
}): string {
  return JSONWebToken.signUserLoginToken({
    tokenData: {
      userId: data.userId,
      email: new Email("master-admin@oneuptime.com"),
      name: new Name("Master Admin"),
      timezone: Timezone.AmericaNew_York,
      isMasterAdmin: data.isMasterAdmin ?? true,
      isGlobalLogin: true,
      sessionId: ObjectID.generate(),
    },
    expiresInSeconds: data.expiresInSeconds ?? 900,
  });
}

function makeRequestWithCookie(token: string): ExpressRequest {
  return {
    cookies: {
      [CookieUtil.getUserTokenKey()]: token,
    },
    headers: {},
  } as unknown as ExpressRequest;
}

function makeRequestWithBearerHeader(token: string): ExpressRequest {
  return {
    cookies: {},
    headers: {
      authorization: `Bearer ${token}`,
    },
  } as unknown as ExpressRequest;
}

describe("MasterAdminUser.readMasterAdminUserId", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("returns the master admin userId from a valid UserSession access-token cookie", () => {
    const adminUserId: ObjectID = ObjectID.generate();
    const token: string = makeSessionToken({ userId: adminUserId });
    const req: ExpressRequest = makeRequestWithCookie(token);

    const decodeSpy: SpyInstance<typeof JSONWebToken.decode> = jest.spyOn(
      JSONWebToken,
      "decode",
    );

    const result: ObjectID | undefined = readMasterAdminUserId(req);

    expect(result).toBeInstanceOf(ObjectID);
    expect(result?.toString()).toBe(adminUserId.toString());
    expect(decodeSpy).toHaveBeenCalledTimes(1);
    expect(decodeSpy).toHaveBeenCalledWith(
      token,
      JsonWebTokenPurpose.UserSession,
    );
  });

  test("returns the master admin userId from a valid UserSession Authorization Bearer header", () => {
    const adminUserId: ObjectID = ObjectID.generate();
    const token: string = makeSessionToken({ userId: adminUserId });
    const req: ExpressRequest = makeRequestWithBearerHeader(token);

    const result: ObjectID | undefined = readMasterAdminUserId(req);

    expect(result).toBeInstanceOf(ObjectID);
    expect(result?.toString()).toBe(adminUserId.toString());
  });

  test("returns undefined without calling JSONWebToken.decode when no token is present", () => {
    const req: ExpressRequest = {
      cookies: {},
      headers: {},
    } as unknown as ExpressRequest;

    const decodeSpy: SpyInstance<typeof JSONWebToken.decode> = jest.spyOn(
      JSONWebToken,
      "decode",
    );

    expect(readMasterAdminUserId(req)).toBeUndefined();
    expect(decodeSpy).not.toHaveBeenCalled();
  });

  test.each(["", "   "])(
    "returns undefined when the access token is empty or whitespace (%j)",
    (blankToken: string) => {
      const req: ExpressRequest = makeRequestWithCookie(blankToken);

      expect(readMasterAdminUserId(req)).toBeUndefined();
    },
  );

  test("returns undefined for an expired UserSession token", () => {
    const adminUserId: ObjectID = ObjectID.generate();
    const expiredToken: string = makeSessionToken({
      userId: adminUserId,
      expiresInSeconds: -10,
    });
    const req: ExpressRequest = makeRequestWithCookie(expiredToken);

    expect(readMasterAdminUserId(req)).toBeUndefined();
  });

  test("returns undefined for a malformed or tampered token", () => {
    const malformedReq: ExpressRequest = makeRequestWithCookie("not-a-jwt");
    expect(readMasterAdminUserId(malformedReq)).toBeUndefined();

    const validToken: string = makeSessionToken({
      userId: ObjectID.generate(),
    });
    const tamperedToken: string = `${validToken.slice(0, -4)}XXXX`;
    const tamperedReq: ExpressRequest = makeRequestWithCookie(tamperedToken);
    expect(readMasterAdminUserId(tamperedReq)).toBeUndefined();
  });

  test("returns undefined for a token signed with a different secret", () => {
    const foreignToken: string = jwt.sign(
      {
        userId: ObjectID.generate().toString(),
        email: "master-admin@oneuptime.com",
        name: "Master Admin",
        isMasterAdmin: true,
        isGlobalLogin: true,
        purpose: JsonWebTokenPurpose.UserSession,
      },
      "wrong-signing-secret",
      { expiresIn: 900 },
    );

    const req: ExpressRequest = makeRequestWithCookie(foreignToken);

    expect(readMasterAdminUserId(req)).toBeUndefined();
  });

  test("returns undefined for tokens signed for a purpose other than UserSession", () => {
    const userId: ObjectID = ObjectID.generate();
    const sessionId: ObjectID = ObjectID.generate();
    const wrongPurposeTokens: Array<{ name: string; token: string }> = [
      {
        name: "SsoSignIn",
        token: JSONWebToken.sign({
          data: {
            userId: userId,
            email: new Email("master-admin@oneuptime.com"),
            name: new Name("Master Admin"),
            isMasterAdmin: true,
            isGlobalLogin: false,
            projectId: ObjectID.generate(),
            ssoProviderType: SsoProviderType.ProjectSSO,
            ssoProviderId: ObjectID.generate(),
          },
          expiresInSeconds: 900,
          purpose: JsonWebTokenPurpose.SsoSignIn,
        }),
      },
      {
        name: "StatusPageSession",
        token: JSONWebToken.sign({
          data: {
            userId: userId,
            email: new Email("reader@oneuptime.com"),
            statusPageId: ObjectID.generate(),
            sessionId: sessionId,
          },
          expiresInSeconds: 900,
          purpose: JsonWebTokenPurpose.StatusPageSession,
        }),
      },
      {
        name: "UserSessionSignOut",
        token: JSONWebToken.signSessionSignOutToken({
          userId: userId,
          sessionId: sessionId,
          expiresInSeconds: 900,
        }),
      },
      {
        name: "StatusPageSessionSignOut",
        token: JSONWebToken.signStatusPageSessionSignOutToken({
          statusPageId: ObjectID.generate(),
          userId: userId,
          sessionId: sessionId,
          expiresInSeconds: 900,
        }),
      },
      {
        name: "DashboardPrivateUserSession",
        token: JSONWebToken.signDashboardPrivateUserSessionToken({
          dashboardId: ObjectID.generate(),
          userId: userId,
          sessionId: sessionId,
          expiresInSeconds: 900,
        }),
      },
      {
        name: "FormPrivateUserSession",
        token: JSONWebToken.signFormPrivateUserSessionToken({
          formId: ObjectID.generate(),
          userId: userId,
          sessionId: sessionId,
          expiresInSeconds: 900,
        }),
      },
      {
        name: "raw JSON payload without purpose",
        token: JSONWebToken.signJsonPayload(
          {
            userId: userId.toString(),
          },
          900,
        ),
      },
    ];

    for (const entry of wrongPurposeTokens) {
      const req: ExpressRequest = makeRequestWithCookie(entry.token);
      expect({
        purpose: entry.name,
        userId: readMasterAdminUserId(req),
      }).toEqual({
        purpose: entry.name,
        userId: undefined,
      });
    }
  });

  test("returns undefined and never throws when reading the access token throws", () => {
    jest
      .spyOn(UserMiddleware, "getAccessTokenFromExpressRequest")
      .mockImplementation(() => {
        throw new Error("cookie parser failed");
      });

    const req: ExpressRequest = {} as ExpressRequest;

    expect(readMasterAdminUserId(req)).toBeUndefined();
  });
});
