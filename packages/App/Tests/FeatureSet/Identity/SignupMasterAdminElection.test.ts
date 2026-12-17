import {
  buildRequest,
  buildResponse,
  createMockIdentityRouter,
  MockIdentityRouter,
  RouteHandler,
} from "./IdentityRouterTestUtil";
import Exception from "Common/Types/Exception/Exception";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { SIGN_UP_TWO_FACTOR_REQUIRED_FIELD } from "Common/Types/Accounts/MasterAdminTwoFactorRequirement";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * GHSA-3qqq-hprx-g2jw -- the /signup end of the first-Master-Admin election.
 *
 * The route used to decide the outcome itself:
 *
 *     const userCount = await UserService.countBy({ query: {} });
 *     partialUser.isMasterAdmin = userCount.isZero();
 *
 * A count read here and an insert issued later are two separate statements with
 * nothing between them, so two signups arriving together both read zero and both
 * became Master Admin. The decision now belongs to
 * UserService.createUserOnSignup, which makes it under a Redis mutex that also
 * covers the insert (see
 * Common/Tests/Server/Services/UserServiceFirstMasterAdminElection.test.ts).
 *
 * What has to hold at THIS layer, and is what these tests pin:
 *
 *   - the route hands the decision over instead of making one. Any surviving
 *     count-then-assign here would re-open the race no matter how well the
 *     service is locked, so "createUserOnSignup was called and create was not"
 *     is the load-bearing assertion.
 *   - the route hard-clears isMasterAdmin off the request body. Signup creates
 *     with isRoot, which bypasses the column's empty `create: []` access
 *     control -- an isMasterAdmin the client sent would otherwise be persisted
 *     verbatim.
 *   - the invited-user branch, which UPDATEs an existing row rather than
 *     inserting, never touches the column at all.
 * ---------------------------------------------------------------------------
 */

const mockRouter: MockIdentityRouter = createMockIdentityRouter();

let mockBillingEnabled: boolean = false;

// Whether the server's sign-up is turned off (DISABLE_SIGNUP, #12837).
let mockSignupDisabled: boolean = false;

/*
 * The server does not require single sign-on here: every sign-in and sign-up
 * asks SsoRequiredSignIn first, which reads GlobalConfig. Driven for real in
 * SsoRequiredSignInRoutes.test.ts.
 */
jest.mock("Common/Server/Utils/SsoRequiredSignIn", () => {
  return (
    jest.requireActual(
      "./SsoNotRequiredStandIn",
    ) as typeof import("./SsoNotRequiredStandIn")
  ).ssoNotRequired();
});

/*
 * Single sign-on manages nobody's sign-in here: setting up a second step at
 * sign-in, claiming an invited account with a password and a password reset
 * link each ask SsoManagedSignIn first, which reads the server's rule and,
 * since #9763, every project the person is in. Driven for real in
 * SignInMatrixSsoAndTwoFactor.test.ts and ForgotPasswordSsoManaged.test.ts.
 */
jest.mock("Common/Server/Utils/SsoManagedSignIn", () => {
  return (
    jest.requireActual(
      "./SsoManagedSignInStandIn",
    ) as typeof import("./SsoManagedSignInStandIn")
  ).ssoManagesNobody();
});

/*
 * Whether the server requires two-factor authentication of every master
 * admin (#13125), as GlobalConfig holds it. A sign-up that makes a master
 * admin reads it, through the real MasterAdminTwoFactorRequirement.
 */
const getRequireTwoFactorAuthForMasterAdmins: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: {
      getRequireTwoFactorAuthForMasterAdmins: (
        ...args: Array<unknown>
      ): unknown => {
        return getRequireTwoFactorAuthForMasterAdmins(...args);
      },
    },
  };
});

/*
 * IsBillingEnabled is a module-level constant read from process.env at import
 * time, and the test runner exports BILLING_ENABLED=true. Both deployment
 * shapes have to be reachable from one file, so it is served through a getter
 * instead -- Authentication.ts reads it as a property off the module object on
 * every request, so a getter is enough to flip the deployment shape per test.
 *
 * defineProperty rather than `{ ...actual, get IsBillingEnabled() {} }`: at
 * target ES2017 the object spread downlevels to Object.assign, which would
 * evaluate the getter once and copy the resulting value as a plain property.
 */
jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  const mocked: Record<string, unknown> = { ...actual, __esModule: true };

  Object.defineProperty(mocked, "IsBillingEnabled", {
    get: (): boolean => {
      return mockBillingEnabled;
    },
  });

  return mocked;
});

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
    getClientIp: (): string => {
      return "127.0.0.1";
    },
    extractDeviceInfo: (): Record<string, unknown> => {
      return {};
    },
    headerValueToString: (): string => {
      return "";
    },
  };
});

const createEmailVerificationToken: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/EmailVerificationTokenService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      create: (...args: Array<unknown>): unknown => {
        return createEmailVerificationToken(...args);
      },
    },
  };
});

const userFindOneBy: jest.Mock = jest.fn();
const userUpdateOneByIdAndFetch: jest.Mock = jest.fn();
const userCreate: jest.Mock = jest.fn();
const userCreateUserOnSignup: jest.Mock = jest.fn();
const userCountBy: jest.Mock = jest.fn();
const userIsAwaitingFirstAccount: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/UserService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: (...args: Array<unknown>): unknown => {
        return userFindOneBy(...args);
      },
      isAwaitingFirstAccount: (...args: Array<unknown>): unknown => {
        return userIsAwaitingFirstAccount(...args);
      },
      updateOneBy: jest.fn(),
      updateOneById: jest.fn(),
      updateOneByIdAndFetch: (...args: Array<unknown>): unknown => {
        return userUpdateOneByIdAndFetch(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return userCreate(...args);
      },
      createUserOnSignup: (...args: Array<unknown>): unknown => {
        return userCreateUserOnSignup(...args);
      },
      countBy: (...args: Array<unknown>): unknown => {
        return userCountBy(...args);
      },
    },
  };
});

jest.mock("Common/Server/Services/TeamMemberService", () => {
  return {
    __esModule: true,
    default: { findOneBy: jest.fn() },
  };
});

const refreshUserAllPermissions: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/AccessTokenService", () => {
  return {
    __esModule: true,
    default: {
      refreshUserAllPermissions: (...args: Array<unknown>): unknown => {
        return refreshUserAllPermissions(...args);
      },
    },
  };
});

jest.mock("Common/Server/Services/UserTotpAuthService", () => {
  return {
    __esModule: true,
    default: {
      findBy: (): Array<unknown> => {
        return [];
      },
      findOneBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/UserWebAuthnService", () => {
  return {
    __esModule: true,
    default: {
      findBy: (): Array<unknown> => {
        return [];
      },
      verifyAuthentication: jest.fn(),
    },
  };
});

const createSession: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/UserSessionService", () => {
  return {
    __esModule: true,
    default: {
      createSession: (...args: Array<unknown>): unknown => {
        return createSession(...args);
      },
      findActiveSessionByRefreshToken: jest.fn(),
      revokeSessionById: jest.fn(),
      revokeSessionByRefreshToken: jest.fn(),
      renewSessionWithNewRefreshToken: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/MailService", () => {
  return {
    __esModule: true,
    default: {
      sendMail: (): Promise<void> => {
        return Promise.resolve();
      },
    },
  };
});

jest.mock("Common/Server/DatabaseConfig", () => {
  return {
    __esModule: true,
    default: {
      shouldDisableSignup: (): Promise<boolean> => {
        return Promise.resolve(mockSignupDisabled);
      },
      getBlockedEmailDomains: (): Promise<string> => {
        return Promise.resolve("");
      },
      getHost: (): Promise<unknown> => {
        return Promise.resolve({
          toString: (): string => {
            return "localhost";
          },
        });
      },
      getHttpProtocol: (): Promise<unknown> => {
        return Promise.resolve({
          toString: (): string => {
            return "http://";
          },
        });
      },
    },
  };
});

const setUserCookie: jest.Mock = jest.fn();

jest.mock("Common/Server/Utils/Cookie", () => {
  return {
    __esModule: true,
    default: {
      setUserCookie: (...args: Array<unknown>): unknown => {
        return setUserCookie(...args);
      },
      removeAllCookies: jest.fn(),
      removeCookie: jest.fn(),
      getRefreshTokenFromExpressRequest: jest.fn(),
      getUserTokenKey: jest.fn(),
      getRefreshTokenKey: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Captcha", () => {
  return {
    __esModule: true,
    default: {
      verifyCaptcha: (): Promise<void> => {
        return Promise.resolve();
      },
    },
  };
});

const signUserLoginToken: jest.Mock = jest.fn();

jest.mock("Common/Server/Utils/JsonWebToken", () => {
  return {
    __esModule: true,
    default: {
      sign: (): string => {
        return "signed-token";
      },
      signUserLoginToken: (...args: Array<unknown>): string => {
        signUserLoginToken(...args);
        return "signed-user-token";
      },
    },
  };
});

jest.mock("../../../FeatureSet/Identity/Utils/AuthenticationEmail", () => {
  return {
    __esModule: true,
    default: {
      sendVerificationEmail: jest.fn(),
      sendCompleteRegistrationEmail: jest.fn(),
    },
  };
});

/*
 * Claiming an invited account needs a registration token from the invitation
 * email (GHSA-qg84-6hrg-mr5g). Held true here so the update path stays
 * reachable -- what this file is about is which fields that update writes, not
 * how the claim is authorized. InvitedAccountClaim.test.ts covers the gate.
 */
jest.mock("Common/Server/Utils/UserRegistrationToken", () => {
  return {
    __esModule: true,
    REGISTRATION_TOKEN_EXPIRY_IN_DAYS: 7,
    default: {
      consumeRegistrationToken: (): Promise<boolean> => {
        return Promise.resolve(true);
      },
      generateRegistrationToken: jest.fn(),
      generateRegistrationLink: jest.fn(),
      getRegistrationLink: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
      debug: jest.fn(),
    },
    getLogAttributesFromRequest: (): Record<string, unknown> => {
      return {};
    },
  };
});

const sendErrorResponse: jest.Mock = jest.fn();
const sendEntityResponse: jest.Mock = jest.fn();

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendErrorResponse: (...args: Array<unknown>): unknown => {
        return sendErrorResponse(...args);
      },
      sendEmptySuccessResponse: jest.fn(),
      sendEntityResponse: (...args: Array<unknown>): unknown => {
        return sendEntityResponse(...args);
      },
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

// Importing the router registers every handler on the mock router above.
import "../../../FeatureSet/Identity/API/Authentication";

type InvokeResult = {
  nextError: Exception | null;
};

type InvokeFunction = (body: unknown) => Promise<InvokeResult>;

const signup: InvokeFunction = async (body: unknown): Promise<InvokeResult> => {
  const handler: RouteHandler = mockRouter.match("post", "/signup");
  const req: ExpressRequest = buildRequest(body);
  const res: ExpressResponse = buildResponse();

  let nextError: Exception | null = null;

  const next: NextFunction = ((err?: Exception): void => {
    if (err) {
      nextError = err;
    }
  }) as unknown as NextFunction;

  await handler(req, res, next);

  return { nextError };
};

type SignupBodyFunction = (data?: Record<string, unknown>) => unknown;

const signupBody: SignupBodyFunction = (
  data?: Record<string, unknown>,
): unknown => {
  return {
    data: {
      email: { _type: "Email", value: "new-user@example.com" },
      password: { _type: "HashedString", value: "correct-horse-battery" },
      name: { _type: "Name", value: "New User" },
      companyName: "Example Inc",
      ...(data || {}),
    },
  };
};

/*
 * The same body plus the registration token an invited person carries over
 * from their invitation email. The value only has to be a well-formed id --
 * the route checks the shape before handing it to UserRegistrationToken, which
 * is stubbed to accept it above.
 */
const invitedSignupBody: SignupBodyFunction = (
  data?: Record<string, unknown>,
): unknown => {
  return {
    ...(signupBody(data) as Record<string, unknown>),
    miscDataProps: {
      registrationToken: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
    },
  };
};

type CreatedUserFunction = () => Record<string, any>;

// The model instance the route handed to UserService.createUserOnSignup.
const createdUser: CreatedUserFunction = (): Record<string, any> => {
  const call: Record<string, any> = userCreateUserOnSignup.mock
    .calls[0]![0] as Record<string, any>;

  return call["user"] as Record<string, any>;
};

// Off, as on a new server, unless a test turns it on.
beforeEach(() => {
  getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(false);
});

describe("Identity /signup -- Master Admin is never decided by the route", () => {
  beforeEach(() => {
    jest.clearAllMocks();

    mockBillingEnabled = false;
    mockSignupDisabled = false;
    userIsAwaitingFirstAccount.mockResolvedValue(false);

    userFindOneBy.mockResolvedValue(null);
    createEmailVerificationToken.mockResolvedValue(null);
    refreshUserAllPermissions.mockResolvedValue(null);
    createSession.mockResolvedValue({
      session: { id: new ObjectID("11111111-1111-4111-8111-111111111111") },
      refreshToken: "refresh-token",
      refreshTokenExpiresAt: new Date(),
    });

    userCreateUserOnSignup.mockImplementation(
      async (data: Record<string, any>): Promise<unknown> => {
        // Stands in for the service: the elected value comes back on the row.
        const user: Record<string, any> = data["user"] as Record<string, any>;
        user["_id"] = "22222222-2222-4222-8222-222222222222";
        return user;
      },
    );
  });

  describe("self-hosted (billing disabled)", () => {
    it("routes a new signup through the atomic election, not a bare create", async () => {
      await signup(signupBody());

      expect(userCreateUserOnSignup).toHaveBeenCalledTimes(1);

      /*
       * UserService.create bypasses the election entirely -- it would persist
       * whatever isMasterAdmin the row happened to carry, with no lock.
       */
      expect(userCreate).not.toHaveBeenCalled();
    });

    it("does not count users itself, which is the read half of the race", async () => {
      await signup(signupBody());

      /*
       * A count here is only ever used to decide isMasterAdmin, and a count
       * taken outside the lock is exactly the vulnerable pattern. There is no
       * legitimate reason for this route to run one again.
       */
      expect(userCountBy).not.toHaveBeenCalled();
    });

    it("hands over a user with isMasterAdmin already cleared", async () => {
      await signup(signupBody());

      expect(createdUser()["isMasterAdmin"]).toBe(false);
    });

    it("clears an isMasterAdmin sent in the request body", async () => {
      await signup(signupBody({ isMasterAdmin: true }));

      expect(createdUser()["isMasterAdmin"]).toBe(false);
    });

    it("clears a string-typed isMasterAdmin sent in the request body", async () => {
      await signup(signupBody({ isMasterAdmin: "true" }));

      expect(createdUser()["isMasterAdmin"]).toBe(false);
    });

    it("clears isMasterAdmin even when the body also spoofs other privileged columns", async () => {
      await signup(
        signupBody({
          isMasterAdmin: true,
          isBlocked: false,
          isDisabled: false,
        }),
      );

      expect(createdUser()["isMasterAdmin"]).toBe(false);
    });

    it("marks the email verified when there is no billing to gate on", async () => {
      await signup(signupBody());

      expect(createdUser()["isEmailVerified"]).toBe(true);
    });

    it("logs the caller in with the isMasterAdmin the service actually persisted", async () => {
      userCreateUserOnSignup.mockImplementation(
        async (data: Record<string, any>): Promise<unknown> => {
          const user: Record<string, any> = data["user"] as Record<string, any>;
          user["_id"] = "22222222-2222-4222-8222-222222222222";
          // The election ran and this caller won.
          user["isMasterAdmin"] = true;
          return user;
        },
      );

      await signup(signupBody());

      expect(signUserLoginToken).toHaveBeenCalledTimes(1);

      const tokenCall: Record<string, any> = signUserLoginToken.mock
        .calls[0]![0] as Record<string, any>;

      /*
       * The claim has to follow the persisted row, not the request. Reading it
       * back off `partialUser` would hand out a master-admin JWT to whichever
       * racer lost.
       */
      expect(tokenCall["tokenData"]["isMasterAdmin"]).toBe(true);
      expect(sendEntityResponse).toHaveBeenCalled();
    });

    it("gives the loser of an election an ordinary, non-master-admin session", async () => {
      await signup(signupBody());

      const tokenCall: Record<string, any> = signUserLoginToken.mock
        .calls[0]![0] as Record<string, any>;

      expect(tokenCall["tokenData"]["isMasterAdmin"]).toBe(false);
    });

    it("propagates a failed election instead of falling back to an unlocked create", async () => {
      userCreateUserOnSignup.mockRejectedValue(
        new Error("canceling statement due to lock timeout"),
      );

      const result: InvokeResult = await signup(signupBody());

      expect(result.nextError).toBeInstanceOf(Error);
      expect(userCreate).not.toHaveBeenCalled();
      expect(signUserLoginToken).not.toHaveBeenCalled();
    });
  });

  describe("hosted (billing enabled)", () => {
    beforeEach(() => {
      mockBillingEnabled = true;
    });

    it("still routes through the election helper", async () => {
      await signup(signupBody());

      expect(userCreateUserOnSignup).toHaveBeenCalledTimes(1);
      expect(userCreate).not.toHaveBeenCalled();
    });

    it("clears isMasterAdmin from the body", async () => {
      await signup(signupBody({ isMasterAdmin: true }));

      expect(createdUser()["isMasterAdmin"]).toBe(false);
    });

    it("leaves the email unverified so the verification mail still gates the account", async () => {
      await signup(signupBody());

      expect(createdUser()["isEmailVerified"]).toBe(false);
    });
  });

  describe("invited user completing signup (existing row, no password)", () => {
    beforeEach(() => {
      userFindOneBy.mockResolvedValue({
        _id: "33333333-3333-4333-8333-333333333333",
        id: new ObjectID("33333333-3333-4333-8333-333333333333"),
        password: undefined,
      });

      userUpdateOneByIdAndFetch.mockResolvedValue({
        _id: "33333333-3333-4333-8333-333333333333",
        id: new ObjectID("33333333-3333-4333-8333-333333333333"),
        email: {
          toString: (): string => {
            return "invited@example.com";
          },
        },
        isMasterAdmin: false,
      });
    });

    it("updates the existing row instead of creating one", async () => {
      await signup(invitedSignupBody({ email: "invited@example.com" }));

      expect(userUpdateOneByIdAndFetch).toHaveBeenCalledTimes(1);
      expect(userCreateUserOnSignup).not.toHaveBeenCalled();
      expect(userCreate).not.toHaveBeenCalled();
    });

    it("never writes isMasterAdmin on the update path", async () => {
      await signup(invitedSignupBody({ isMasterAdmin: true }));

      const call: Record<string, any> = userUpdateOneByIdAndFetch.mock
        .calls[0]![0] as Record<string, any>;

      /*
       * There is nothing to elect here: a row already existing means the
       * instance is not empty. The update must carry only the fields signup
       * fills in, so an invited account can never be promoted by re-signing up.
       *
       * isEmailVerified is on that list because the registration token this
       * request spent arrived by email, which is the same proof /verify-email
       * asks for.
       */
      expect(Object.keys(call["data"])).toEqual([
        "password",
        "name",
        "companyPhoneNumber",
        "companyName",
        "isEmailVerified",
      ]);
      expect(call["data"]["isMasterAdmin"]).toBeUndefined();
    });
  });

  describe("existing user with a password", () => {
    it("is rejected without creating or electing anything", async () => {
      userFindOneBy.mockResolvedValue({
        _id: "44444444-4444-4444-8444-444444444444",
        id: new ObjectID("44444444-4444-4444-8444-444444444444"),
        password: "already-hashed",
      });

      await signup(signupBody());

      expect(sendErrorResponse).toHaveBeenCalled();
      expect(userCreateUserOnSignup).not.toHaveBeenCalled();
      expect(userCreate).not.toHaveBeenCalled();
      expect(userUpdateOneByIdAndFetch).not.toHaveBeenCalled();
    });
  });

  /*
   * #12837: the first account of a self-hosted server is created only with
   * the server's setup token, which the setup link carries in the sign-up's
   * miscDataProps. The election checks it (UserService.createUserOnSignup);
   * the route hands it over, and lets it past a sign-up switch that is off
   * from the first start (DISABLE_SIGNUP) - only while the server waits for
   * its first account.
   */
  describe("the setup token", () => {
    const SETUP_TOKEN: string = "the-servers-setup-token";
    let tokenBefore: string | undefined;

    const setupLinkBody: SignupBodyFunction = (
      data?: Record<string, unknown>,
    ): unknown => {
      return {
        ...(signupBody(data) as Record<string, unknown>),
        miscDataProps: { setupToken: ` ${SETUP_TOKEN} ` },
      };
    };

    // What the route handed the election, besides the user.
    const handedToken: () => unknown = (): unknown => {
      return (
        userCreateUserOnSignup.mock.calls[0]![0] as Record<string, unknown>
      )["setupToken"];
    };

    beforeEach(() => {
      tokenBefore = process.env["ONEUPTIME_SETUP_TOKEN"];
      process.env["ONEUPTIME_SETUP_TOKEN"] = SETUP_TOKEN;
    });

    afterEach(() => {
      if (tokenBefore === undefined) {
        delete process.env["ONEUPTIME_SETUP_TOKEN"];
      } else {
        process.env["ONEUPTIME_SETUP_TOKEN"] = tokenBefore;
      }
    });

    it("hands the setup link's token to the election", async () => {
      await signup(setupLinkBody());

      expect(handedToken()).toBe(SETUP_TOKEN);
    });

    it("hands none over for a sign-up without the link", async () => {
      await signup(signupBody());

      expect(userCreateUserOnSignup).toHaveBeenCalledTimes(1);
      expect(handedToken()).toBeUndefined();
    });

    describe("while sign-up is turned off", () => {
      beforeEach(() => {
        mockSignupDisabled = true;
      });

      it("the setup link still creates the first account", async () => {
        userIsAwaitingFirstAccount.mockResolvedValue(true);

        const result: InvokeResult = await signup(setupLinkBody());

        expect(result.nextError).toBeNull();
        expect(userCreateUserOnSignup).toHaveBeenCalledTimes(1);
        expect(handedToken()).toBe(SETUP_TOKEN);
      });

      it("a sign-up without it is refused, and creates nothing", async () => {
        userIsAwaitingFirstAccount.mockResolvedValue(true);

        await signup(signupBody());

        expect(sendErrorResponse).toHaveBeenCalled();
        expect(userCreateUserOnSignup).not.toHaveBeenCalled();
      });

      it("a wrong token is refused, and the database is not asked", async () => {
        userIsAwaitingFirstAccount.mockResolvedValue(true);

        await signup({
          ...(signupBody() as Record<string, unknown>),
          miscDataProps: { setupToken: "a-guess" },
        });

        expect(sendErrorResponse).toHaveBeenCalled();
        expect(userCreateUserOnSignup).not.toHaveBeenCalled();
        expect(userIsAwaitingFirstAccount).not.toHaveBeenCalled();
      });

      it("once the server has an account, the token opens nothing: the switch decides", async () => {
        userIsAwaitingFirstAccount.mockResolvedValue(false);

        await signup(setupLinkBody());

        expect(sendErrorResponse).toHaveBeenCalled();
        expect(userCreateUserOnSignup).not.toHaveBeenCalled();
      });
    });
  });
});

/*
 * ---------------------------------------------------------------------------
 * THE FIRST ADMIN OF A SERVER THAT REQUIRES TWO-FACTOR AUTHENTICATION OF EVERY
 * MASTER ADMIN (#13125).
 *
 * A sign-up asks for no second step, so an account required to use one is
 * made and not signed in: the answer carries the account and no session,
 * says why (SIGN_UP_TWO_FACTOR_REQUIRED_FIELD), and the sign-up page sends
 * its person to sign in with their new password, which has them set up an
 * authenticator app or a security key. The first admin of a server whose
 * switch is on, and an invited account required to use it before it was
 * claimed. Everyone else is signed in as before, and nobody else's sign-up
 * reads the switch.
 * ---------------------------------------------------------------------------
 */
describe("Identity /signup -- an account that must use two-factor authentication", () => {
  // The answer's miscData.
  const answer: () => JSONObject = (): JSONObject => {
    const call: Array<unknown> | undefined = sendEntityResponse.mock
      .calls[0] as Array<unknown> | undefined;

    return ((call?.[4] as JSONObject | undefined)?.["miscData"] ||
      {}) as JSONObject;
  };

  const expectNoSession: () => void = (): void => {
    expect(createSession).not.toHaveBeenCalled();
    expect(signUserLoginToken).not.toHaveBeenCalled();
    expect(setUserCookie).not.toHaveBeenCalled();
    expect(refreshUserAllPermissions).not.toHaveBeenCalled();
  };

  // The election this caller won: the first account, the server's first admin.
  const electedFirstAdmin: () => void = (): void => {
    userCreateUserOnSignup.mockImplementation(
      async (data: Record<string, any>): Promise<unknown> => {
        const user: Record<string, any> = data["user"] as Record<string, any>;
        user["_id"] = "22222222-2222-4222-8222-222222222222";
        user["isMasterAdmin"] = true;
        return user;
      },
    );
  };

  beforeEach(() => {
    jest.clearAllMocks();

    mockBillingEnabled = false;
    mockSignupDisabled = false;
    userIsAwaitingFirstAccount.mockResolvedValue(false);
    userFindOneBy.mockResolvedValue(null);
    createEmailVerificationToken.mockResolvedValue(null);
    refreshUserAllPermissions.mockResolvedValue(null);
    createSession.mockResolvedValue({
      session: { id: new ObjectID("11111111-1111-4111-8111-111111111111") },
      refreshToken: "refresh-token",
      refreshTokenExpiresAt: new Date(),
    });
    userCreateUserOnSignup.mockImplementation(
      async (data: Record<string, any>): Promise<unknown> => {
        const user: Record<string, any> = data["user"] as Record<string, any>;
        user["_id"] = "22222222-2222-4222-8222-222222222222";
        return user;
      },
    );
  });

  it("the first admin, while the server requires it: made, and not signed in - the answer says why", async () => {
    getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(true);
    electedFirstAdmin();

    const result: InvokeResult = await signup(signupBody());

    expect(result.nextError).toBeNull();
    expect(sendErrorResponse).not.toHaveBeenCalled();
    expect(userCreateUserOnSignup).toHaveBeenCalledTimes(1);
    expect(sendEntityResponse).toHaveBeenCalledTimes(1);
    expect(answer()[SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]).toBe(true);
    expectNoSession();
  });

  it("the first admin, while the server does not: signed in, as before", async () => {
    electedFirstAdmin();

    await signup(signupBody());

    expect(getRequireTwoFactorAuthForMasterAdmins).toHaveBeenCalledTimes(1);
    expect(createSession).toHaveBeenCalledTimes(1);
    expect(signUserLoginToken).toHaveBeenCalledTimes(1);
    expect(setUserCookie).toHaveBeenCalledTimes(1);
    expect(answer()[SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]).toBeUndefined();
  });

  it("an account that is no master admin is signed in, and the switch is never read", async () => {
    getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(true);

    await signup(signupBody());

    expect(getRequireTwoFactorAuthForMasterAdmins).not.toHaveBeenCalled();
    expect(createSession).toHaveBeenCalledTimes(1);
    expect(answer()[SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]).toBeUndefined();
  });

  it("a switch that cannot be read signs the first admin in nowhere: the account is made, and its person signs in with the second step it may need", async () => {
    getRequireTwoFactorAuthForMasterAdmins.mockRejectedValue(
      new Error("connection refused"),
    );
    electedFirstAdmin();

    const result: InvokeResult = await signup(signupBody());

    expect(result.nextError).toBeNull();
    expect(userCreateUserOnSignup).toHaveBeenCalledTimes(1);
    expect(answer()[SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]).toBe(true);
    expectNoSession();
  });

  describe("an invited account, claimed", () => {
    const INVITED_ID: string = "33333333-3333-4333-8333-333333333333";

    const claimed: (row: Record<string, unknown>) => void = (
      row: Record<string, unknown>,
    ): void => {
      userFindOneBy.mockResolvedValue({
        _id: INVITED_ID,
        id: new ObjectID(INVITED_ID),
        password: undefined,
      });

      userUpdateOneByIdAndFetch.mockResolvedValue({
        _id: INVITED_ID,
        id: new ObjectID(INVITED_ID),
        email: {
          toString: (): string => {
            return "invited@example.com";
          },
        },
        isMasterAdmin: false,
        enableTwoFactorAuth: false,
        ...row,
      });
    };

    it("made a master admin before it was claimed, while the server requires it: not signed in", async () => {
      getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(true);
      claimed({ isMasterAdmin: true });

      await signup(invitedSignupBody({ email: "invited@example.com" }));

      expect(answer()[SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]).toBe(true);
      expectNoSession();
    });

    it("required to use it by a master admin (Require Two Factor Auth): not signed in, and the switch is never read", async () => {
      claimed({ enableTwoFactorAuth: true });

      await signup(invitedSignupBody({ email: "invited@example.com" }));

      expect(getRequireTwoFactorAuthForMasterAdmins).not.toHaveBeenCalled();
      expect(answer()[SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]).toBe(true);
      expectNoSession();
    });

    it("a master admin whose account single sign-on made is left out: signed in", async () => {
      getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(true);
      claimed({ isMasterAdmin: true, isPasswordGenerated: true });

      await signup(invitedSignupBody({ email: "invited@example.com" }));

      expect(getRequireTwoFactorAuthForMasterAdmins).not.toHaveBeenCalled();
      expect(createSession).toHaveBeenCalledTimes(1);
      expect(answer()[SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]).toBeUndefined();
    });

    it("anyone else is signed in, as before", async () => {
      getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(true);
      claimed({});

      await signup(invitedSignupBody({ email: "invited@example.com" }));

      expect(createSession).toHaveBeenCalledTimes(1);
      expect(answer()[SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]).toBeUndefined();
    });
  });
});
