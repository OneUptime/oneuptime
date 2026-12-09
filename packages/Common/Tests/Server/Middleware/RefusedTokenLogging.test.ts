import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import AccessTokenService from "../../../Server/Services/AccessTokenService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import CookieUtil from "../../../Server/Utils/Cookie";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import logger from "../../../Server/Utils/Logger";
import Response from "../../../Server/Utils/Response";
import TokenSigningKey from "../../../Server/Utils/TokenSigningKey";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import Exception from "../../../Types/Exception/Exception";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import JsonWebTokenPurpose from "../../../Types/JsonWebTokenPurpose";
import ObjectID from "../../../Types/ObjectID";
import { UserGlobalAccessPermission } from "../../../Types/Permission";
import SsoProviderType from "../../../Types/SSO/SsoProviderType";
import { getJestSpyOn } from "../../Spy";
import { treatEverySessionAsLive } from "../TestingUtils/LiveSessions";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import jwt from "jsonwebtoken";

/*
 * A TOKEN A CLIENT SENDS THAT IS REFUSED IS LOGGED ONCE, AT DEBUG, WITH WHY
 * (#12175).
 *
 * An access token lives 15 minutes. The mobile app resuming with a stale
 * one, a few requests sent together as it expires, a browser whose clock
 * runs behind, a realtime join decided from a handshake whose token has
 * expired since, a malformed token from anyone: each is a client's, and
 * the 401 that answers it is how the client knows to renew. Each wrote an
 * ERROR line with a stack trace - jsonwebtoken's errors declare no class,
 * so each was counted as a fault of OneUptime's own and, with log export
 * on, could become an Issue - and the middleware wrote a second line
 * before the 401. One request across projects carrying a stale SSO
 * sign-in wrote another for it.
 *
 * Now JSONWebToken logs why it refused a client's token once, at debug, and
 * nothing else logs it again. What OneUptime itself got wrong - a claim of
 * a token it signed that cannot be read - is still an error.
 *
 * Tokens are signed and read with the real JSONWebToken, so each refusal
 * is jsonwebtoken's own.
 */

const USER_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const PROJECT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

type ClaimsFunction = () => Dictionary<string | boolean>;

// A session's claims, as an access token holds them.
const sessionClaims: ClaimsFunction = (): Dictionary<string | boolean> => {
  return {
    userId: USER_ID.toString(),
    email: "reader@example.com",
    name: "Reader",
    isMasterAdmin: false,
    isGlobalLogin: true,
    sessionId: ObjectID.generate().toString(),
  };
};

// A project's SSO sign-in's claims.
const ssoClaims: ClaimsFunction = (): Dictionary<string | boolean> => {
  return {
    userId: USER_ID.toString(),
    email: "reader@example.com",
    name: "Reader",
    isMasterAdmin: false,
    projectId: PROJECT_ID.toString(),
    ssoProviderId: ObjectID.generate().toString(),
    ssoProviderType: SsoProviderType.ProjectSSO,
  };
};

type SignFunction = (
  claims: Dictionary<string | boolean>,
  options: jwt.SignOptions,
  key?: string,
) => string;

const sign: SignFunction = (
  claims: Dictionary<string | boolean>,
  options: jwt.SignOptions,
  key?: string,
): string => {
  return jwt.sign(claims, key || TokenSigningKey.get(), options);
};

/*
 * Tokens a client sends that are refused, each with the reason jsonwebtoken
 * or JSONWebToken gives.
 */
const REFUSED_SESSION_TOKENS: Array<[string, () => string, string]> = [
  [
    "an access token that has expired",
    (): string => {
      return sign(sessionClaims(), { expiresIn: -60 });
    },
    "jwt expired",
  ],
  [
    "a token signed with another key",
    (): string => {
      return sign(
        sessionClaims(),
        { expiresIn: 60 },
        `${TokenSigningKey.get()}-another-key`,
      );
    },
    "invalid signature",
  ],
  [
    "a value that is no token",
    (): string => {
      return "not-a-jwt";
    },
    "jwt malformed",
  ],
  [
    "a token that is not valid yet",
    (): string => {
      return sign(sessionClaims(), { expiresIn: 600, notBefore: 300 });
    },
    "jwt not active",
  ],
  [
    "an SSO sign-in sent as a session",
    (): string => {
      return sign(
        { ...ssoClaims(), purpose: JsonWebTokenPurpose.SsoSignIn },
        { expiresIn: 60 },
      );
    },
    "not one OneUptime signed for this use",
  ],
];

let loggedErrors: jest.Spied<typeof logger.error>;
let loggedWarnings: jest.Spied<typeof logger.warn>;
let loggedInfo: jest.Spied<typeof logger.info>;
let loggedDebug: jest.Spied<typeof logger.debug>;

type RefusalsLoggedFunction = () => Array<string>;

// What was logged at debug about a refused token.
const refusalsLogged: RefusalsLoggedFunction = (): Array<string> => {
  return (loggedDebug.mock.calls as Array<Array<unknown>>)
    .map((call: Array<unknown>): unknown => {
      return call[0];
    })
    .filter((line: unknown): line is string => {
      return typeof line === "string" && line.includes("was refused");
    });
};

type ExpectNoErrorOrWarningFunction = () => void;

const expectNoErrorOrWarning: ExpectNoErrorOrWarningFunction = (): void => {
  expect(loggedErrors).not.toHaveBeenCalled();
  expect(loggedWarnings).not.toHaveBeenCalled();
  expect(loggedInfo).not.toHaveBeenCalled();
};

beforeEach(() => {
  jest.clearAllMocks();

  loggedErrors = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
  loggedWarnings = jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined;
  });
  loggedInfo = jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
  loggedDebug = jest.spyOn(logger, "debug").mockImplementation(() => {
    return undefined;
  });

  getJestSpyOn(Response, "sendErrorResponse").mockImplementation(() => {
    return undefined as never;
  });
  getJestSpyOn(
    AccessTokenService,
    "getUserGlobalAccessPermission",
  ).mockResolvedValue({
    _type: "UserGlobalAccessPermission",
    projectIds: [],
    globalPermissions: [],
  } as UserGlobalAccessPermission);
  getJestSpyOn(UserService, "updateLastActive").mockResolvedValue(undefined);
  getJestSpyOn(ProjectService, "updateLastActive").mockResolvedValue(undefined);
  getJestSpyOn(UserService, "isUserBlocked").mockResolvedValue(false);
  getJestSpyOn(UserService, "isUserMasterAdmin").mockResolvedValue(false);
  treatEverySessionAsLive();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("JSONWebToken, refusing a token a client sent", () => {
  test.each(REFUSED_SESSION_TOKENS)(
    "%s: refused as before, and logged once, at debug, with why - never as an error or a warning",
    (_: string, token: () => string, reason: string) => {
      expect(() => {
        return JSONWebToken.decode(token(), JsonWebTokenPurpose.UserSession);
      }).toThrow(new BadDataException("AccessToken is invalid or expired"));

      expectNoErrorOrWarning();

      const refusals: Array<string> = refusalsLogged();

      expect(refusals).toHaveLength(1);
      expect(refusals[0]).toContain(reason);
      expect(refusals[0]).toContain(JsonWebTokenPurpose.UserSession);
    },
  );

  test("every reader of a token that names someone logs a refusal so", () => {
    const expired: string = sign(sessionClaims(), { expiresIn: -60 });
    const readers: Array<[string, () => unknown]> = [
      [
        "decodeSessionToSignOut",
        (): unknown => {
          return JSONWebToken.decodeSessionToSignOut(expired);
        },
      ],
      [
        "decodeStatusPageSessionToSignOut",
        (): unknown => {
          return JSONWebToken.decodeStatusPageSessionToSignOut(expired);
        },
      ],
      [
        "decodeDashboardPrivateUserSession",
        (): unknown => {
          return JSONWebToken.decodeDashboardPrivateUserSession(expired);
        },
      ],
      [
        "decodeDashboardPrivateUserSessionToSignOut",
        (): unknown => {
          return JSONWebToken.decodeDashboardPrivateUserSessionToSignOut(
            expired,
          );
        },
      ],
      [
        "decodeFormPrivateUserSession",
        (): unknown => {
          return JSONWebToken.decodeFormPrivateUserSession(expired);
        },
      ],
      [
        "decodeFormPrivateUserSessionToSignOut",
        (): unknown => {
          return JSONWebToken.decodeFormPrivateUserSessionToSignOut(expired);
        },
      ],
    ];

    for (const [name, read] of readers) {
      loggedDebug.mockClear();

      expect(read).toThrow(
        new BadDataException("AccessToken is invalid or expired"),
      );

      const refusals: Array<string> = refusalsLogged();

      expect({ name: name, refusals: refusals.length }).toEqual({
        name: name,
        refusals: 1,
      });
      expect(refusals[0]).toContain("jwt expired");
    }

    expectNoErrorOrWarning();
  });

  test("a claim of a token OneUptime signed that cannot be read is OneUptime's own fault: still an error", () => {
    const unreadable: string = sign(
      {
        ...sessionClaims(),
        email: "not an email address",
        purpose: JsonWebTokenPurpose.UserSession,
      },
      { expiresIn: 60 },
    );

    expect(() => {
      return JSONWebToken.decode(unreadable, JsonWebTokenPurpose.UserSession);
    }).toThrow(new BadDataException("AccessToken is invalid or expired"));

    expect(loggedErrors).toHaveBeenCalledTimes(1);
    expect(refusalsLogged()).toEqual([]);
  });
});

type BuildRequestFunction = (data: {
  cookies?: Dictionary<string>;
  headers?: Dictionary<string>;
}) => OneUptimeRequest;

const buildRequest: BuildRequestFunction = (data: {
  cookies?: Dictionary<string>;
  headers?: Dictionary<string>;
}): OneUptimeRequest => {
  return {
    params: {},
    query: {},
    body: {},
    cookies: data.cookies || {},
    headers: { tenantid: "", ...(data.headers || {}) },
  } as unknown as OneUptimeRequest;
};

type SentErrorFunction = () => Exception | undefined;

const sentError: SentErrorFunction = (): Exception | undefined => {
  const calls: Array<Array<unknown>> = (
    Response.sendErrorResponse as unknown as Mock<
      (...args: Array<unknown>) => unknown
    >
  ).mock.calls;

  expect(calls).toHaveLength(1);

  return calls[0]?.[2] as Exception | undefined;
};

describe("a request whose access token has expired", () => {
  test.each([
    [
      "in the access-token cookie, as a browser sends it",
      (token: string): OneUptimeRequest => {
        return buildRequest({
          cookies: { [CookieUtil.getUserTokenKey()]: token },
        });
      },
    ],
    [
      "as a bearer token, as the mobile app sends it",
      (token: string): OneUptimeRequest => {
        return buildRequest({ headers: { authorization: `Bearer ${token}` } });
      },
    ],
  ])(
    "%s: is answered 401 so the client renews, with nothing logged as an error or a warning",
    async (_: string, request: (token: string) => OneUptimeRequest) => {
      const next: Mock<() => void> = jest.fn();

      await UserMiddleware.getUserMiddleware(
        request(sign(sessionClaims(), { expiresIn: -60 })),
        { set: jest.fn() } as unknown as ExpressResponse,
        next as unknown as NextFunction,
      );

      const answer: Exception | undefined = sentError();

      expect(answer).toBeInstanceOf(NotAuthenticatedException);
      expect(answer?.code).toBe(401);
      expect(next).not.toHaveBeenCalled();

      expectNoErrorOrWarning();

      // Why, once: JSONWebToken said it, and the middleware does not say it again.
      const refusals: Array<string> = refusalsLogged();

      expect(refusals).toHaveLength(1);
      expect(refusals[0]).toContain("jwt expired");
    },
  );

  test("a token signed with another key is answered 401, and said once at debug with why", async () => {
    await UserMiddleware.getUserMiddleware(
      buildRequest({
        headers: {
          authorization: `Bearer ${sign(
            sessionClaims(),
            { expiresIn: 60 },
            `${TokenSigningKey.get()}-another-key`,
          )}`,
        },
      }),
      { set: jest.fn() } as unknown as ExpressResponse,
      jest.fn() as unknown as NextFunction,
    );

    expect(sentError()?.code).toBe(401);
    expectNoErrorOrWarning();
    expect(refusalsLogged()).toEqual([
      expect.stringContaining("invalid signature"),
    ]);
  });
});

describe("the SSO sign-ins a request carries, when they are refused", () => {
  test("an expired SSO sign-in - in a cookie, in x-sso-tokens and as the Global one - is left out, with nothing logged as an error or a warning", () => {
    const expiredProjectSignIn: string = sign(
      { ...ssoClaims(), purpose: JsonWebTokenPurpose.SsoSignIn },
      { expiresIn: -60 },
    );
    const expiredGlobalSignIn: string = sign(
      {
        ...ssoClaims(),
        projectId: "",
        ssoProviderType: SsoProviderType.GlobalSSO,
        purpose: JsonWebTokenPurpose.SsoSignIn,
      },
      { expiresIn: -60 },
    );
    const req: ExpressRequest = buildRequest({
      cookies: {
        [`${CookieUtil.getSSOKey()}${PROJECT_ID.toString()}`]:
          expiredProjectSignIn,
        [CookieUtil.getGlobalSSOKey()]: expiredGlobalSignIn,
      },
      headers: {
        "x-sso-tokens": JSON.stringify({
          [PROJECT_ID.toString()]: expiredProjectSignIn,
        }),
      },
    }) as unknown as ExpressRequest;

    expect(UserMiddleware.getSsoTokens(req)).toEqual({});
    expect(UserMiddleware.getGlobalSsoTokenData(req)).toBeNull();

    expectNoErrorOrWarning();

    for (const refusal of refusalsLogged()) {
      expect(refusal).toContain("jwt expired");
    }

    expect(refusalsLogged().length).toBeGreaterThan(0);
  });

  test("an x-sso-tokens header that is not JSON is a client's too: left out, and not an error", () => {
    const req: ExpressRequest = buildRequest({
      headers: { "x-sso-tokens": "{not json" },
    }) as unknown as ExpressRequest;

    expect(UserMiddleware.getSsoTokens(req)).toEqual({});

    expectNoErrorOrWarning();
    expect(loggedDebug).toHaveBeenCalled();
  });
});
