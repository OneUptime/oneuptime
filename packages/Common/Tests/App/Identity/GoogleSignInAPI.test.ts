import User from "../../../Models/DatabaseModels/User";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import UserService from "../../../Server/Services/UserService";
import UserSessionService from "../../../Server/Services/UserSessionService";
import CookieUtil from "../../../Server/Utils/Cookie";
import { ExpressRequest, ExpressResponse } from "../../../Server/Utils/Express";
import GoogleSignInClient, {
  GoogleIdentity,
  GoogleSignInError,
} from "../../../Server/Utils/GoogleSignIn/GoogleSignInClient";
import Response from "../../../Server/Utils/Response";
import Email from "../../../Types/Email";
import ObjectID from "../../../Types/ObjectID";
import AuthenticationEmail from "../../../../App/FeatureSet/Identity/Utils/AuthenticationEmail";
import GoogleSignInRouter from "../../../../App/FeatureSet/Identity/API/GoogleSignIn";
import { SSO_REQUIRED_SIGN_IN_MESSAGE } from "../../../Types/SSO/SignInMethods";
import { getFirstAdminProviderSignInMessage } from "../../../Types/Accounts/FirstAdminSetup";
import {
  BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE,
  DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
} from "../../../Types/Accounts/SignInMessages";
import { setTestBillingEnabled } from "../../Server/Enterprise/TestBillingFlag";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import { SignInMethod } from "../../../Types/UserSession/SessionSignIn";
import {
  REAUTHENTICATE_QUERY_PARAM,
  SignInAgainRefusal,
} from "../../../Types/Accounts/Reauthentication";

/*
 * Continue with Google's two endpoints. The callback is where a Google
 * account becomes a OneUptime session, so who it signs in is pinned here -
 * by the same rules as Sign in with Microsoft's (MicrosoftSignInAPI.test.ts),
 * which both take from Identity/Utils/ProviderSignIn:
 *
 *   - only with the state, nonce and PKCE verifier it sent the browser off
 *     with, from a cookie only the callback path receives;
 *   - an existing user only when their address is verified, they are not
 *     blocked, and they have no second factor and are not a master admin
 *     (this sign-in would skip what protects those accounts);
 *   - a new user only where sign-up is open, with the attribution the
 *     visitor arrived with, and a sign-up the Dashboard reports;
 *   - nobody while the whole server requires single sign-on: it is not SSO,
 *     and no master admin signs in this way (SsoRequiredSignIn), so neither
 *     endpoint signs anyone in then, nor when that cannot be read;
 *   - nobody at all where this server has no Google OAuth client.
 */

// Whether this server has a Google OAuth client: what each test says.
let mockGoogleClientId: string | null = "sign-in-client-id";

jest.mock("../../../Server/EnvironmentConfig", () => {
  const flag: typeof import("../../Server/Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../../Server/Enterprise/TestBillingFlag",
    ) as typeof import("../../Server/Enterprise/TestBillingFlag");

  /*
   * A self-hosted server, whose first account is its admin's (#12837),
   * unless a test says it is OneUptime Cloud (setTestBillingEnabled): not
   * whatever config.env says, which turns billing on in Common Test.
   */
  const mockedConfig: Record<string, unknown> = flag.withLiveBillingFlag({
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    GoogleSignInClientSecret: "sign-in-client-secret",
  });

  // Read when a request asks for it, not when the module loads.
  Object.defineProperty(mockedConfig, "GoogleSignInClientId", {
    get: (): string | null => {
      return mockGoogleClientId;
    },
  });

  return mockedConfig;
});

jest.mock("../../../Server/Services/UserService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      findOneById: jest.fn(),
      createByEmail: jest.fn(),
      updateOneById: jest.fn(),
      isAwaitingFirstAccount: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Services/UserSessionService", () => {
  return {
    __esModule: true,
    default: { createSession: jest.fn() },
  };
});

jest.mock("../../../Server/Utils/Cookie", () => {
  /*
   * The state cookie is cleared by the real removeCookie, so the response's
   * clearCookie sees the path (and Secure, over HTTPS) every cookie gets.
   */
  const actual: {
    default: { removeCookie: (...args: Array<unknown>) => void };
  } = jest.requireActual("../../../Server/Utils/Cookie");

  return {
    __esModule: true,
    default: {
      setCookie: jest.fn(),
      getCookieFromExpressRequest: jest.fn(),
      setUserCookie: jest.fn(),
      removeCookie: (...args: Array<unknown>): void => {
        actual.default.removeCookie(...args);
      },
    },
  };
});

// The state cookie's payload, readable in the test; signing is JsonWebToken's own business.
jest.mock("../../../Server/Utils/JsonWebToken", () => {
  return {
    __esModule: true,
    default: {
      signJsonPayload: jest.fn((payload: unknown): string => {
        return JSON.stringify(payload);
      }),
      decodeJsonPayload: jest.fn((token: string): unknown => {
        return JSON.parse(token);
      }),
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: { render: jest.fn() },
  };
});

// Whether the server requires single sign-on: what each test says.
const mockIsSsoRequired: jest.Mock = jest.fn();

jest.mock("../../../Server/Utils/SsoRequiredSignIn", () => {
  return {
    __esModule: true,
    default: {
      isSsoRequired: (...args: Array<unknown>): unknown => {
        return mockIsSsoRequired(...args);
      },
    },
  };
});

jest.mock("../../../Server/DatabaseConfig", () => {
  return {
    __esModule: true,
    default: {
      shouldDisableSignup: jest.fn(),
      getBlockedEmailDomains: jest.fn(),
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Identity/Utils/AuthenticationEmail",
  () => {
    return {
      __esModule: true,
      default: { sendVerificationEmail: jest.fn() },
    };
  },
);

const mocked: (fn: unknown) => jest.Mock = (fn: unknown): jest.Mock => {
  return fn as jest.Mock;
};

type Handler = (req: ExpressRequest, res: ExpressResponse) => unknown;

const getHandler: (path: string) => Handler = (path: string): Handler => {
  const stack: Array<{
    route?: { path: string; stack: Array<{ handle: Handler }> };
  }> = (GoogleSignInRouter as unknown as { stack: Array<never> }).stack;

  const layer: { route?: { path: string; stack: Array<{ handle: Handler }> } } =
    stack.find(
      (candidate: {
        route?: { path: string; stack: Array<{ handle: Handler }> };
      }) => {
        return candidate.route?.path === path;
      },
    )!;

  return layer.route!.stack[layer.route!.stack.length - 1]!.handle;
};

const STATE: Record<string, string> = {
  state: "state-from-the-sign-in",
  nonce: "nonce-from-the-sign-in",
  codeVerifier: "verifier-from-the-sign-in",
};

const IDENTITY: GoogleIdentity = {
  email: new Email("ada@example.com"),
  name: "Ada Lovelace",
  subject: "110169484474386276334",
  hostedDomain: "example.com",
  // Session age claims off: Google says nothing of when they signed in.
  authenticatedAt: null,
};

interface FakeResponse {
  res: ExpressResponse;
  redirect: jest.Mock;
  clearCookie: jest.Mock;
}

const createResponse: () => FakeResponse = (): FakeResponse => {
  const redirect: jest.Mock = jest.fn();
  const clearCookie: jest.Mock = jest.fn();

  return {
    res: { redirect, clearCookie } as unknown as ExpressResponse,
    redirect,
    clearCookie,
  };
};

const callbackRequest: (query: Record<string, string>) => ExpressRequest = (
  query: Record<string, string>,
): ExpressRequest => {
  return {
    query: query,
    headers: { "user-agent": "Mozilla/5.0" },
    body: {},
    cookies: {},
    socket: { remoteAddress: "203.0.113.5" },
  } as unknown as ExpressRequest;
};

const existingUser: (overrides?: Partial<User>) => User = (
  overrides?: Partial<User>,
): User => {
  return Object.assign(new User(), {
    _id: ObjectID.generate().toString(),
    email: new Email("ada@example.com"),
    isEmailVerified: true,
    isBlocked: false,
    isMasterAdmin: false,
    enableTwoFactorAuth: false,
    ...overrides,
  });
};

// The title of the message page the callback rendered, if it rendered one.
const renderedTitle: () => string | null = (): string | null => {
  const call: Array<unknown> | undefined = mocked(Response.render).mock
    .calls[0];
  return call ? ((call[3] as { title: string }).title as string) : null;
};

const renderedMessage: () => string | null = (): string | null => {
  const call: Array<unknown> | undefined = mocked(Response.render).mock
    .calls[0];
  return call ? ((call[3] as { message: string }).message as string) : null;
};

afterEach(() => {
  mockGoogleClientId = "sign-in-client-id";
});

describe("GET /google/sign-in", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    mockIsSsoRequired.mockResolvedValue(false);
  });

  it("sends the browser to Google, keeping what the callback must match in a signed cookie only the callback sees", async () => {
    const { res, redirect } = createResponse();

    await getHandler("/google/sign-in")(
      { query: {}, headers: {} } as unknown as ExpressRequest,
      res,
    );

    const authorizationUrl: URL = new URL(redirect.mock.calls[0]![0] as string);
    expect(authorizationUrl.hostname).toBe("accounts.google.com");
    expect(authorizationUrl.searchParams.get("client_id")).toBe(
      "sign-in-client-id",
    );
    expect(authorizationUrl.searchParams.get("redirect_uri")).toMatch(
      /\/identity\/google\/callback$/,
    );

    const [, name, value, options] = mocked(CookieUtil.setCookie).mock
      .calls[0] as [unknown, string, string, Record<string, unknown>];

    expect(name).toBe("oneuptime-google-sign-in");
    expect(options).toMatchObject({
      path: "/identity/google",
      httpOnly: true,
      maxAge: 10 * 60 * 1000,
    });

    const stored: Record<string, string> = JSON.parse(value);
    expect(stored["state"]).toBe(authorizationUrl.searchParams.get("state"));
    expect(stored["nonce"]).toBe(authorizationUrl.searchParams.get("nonce"));
    // Only the challenge goes to Google; the verifier stays in the cookie.
    expect(authorizationUrl.toString()).not.toContain(stored["codeVerifier"]);
  });

  it("starts no sign-in while the server requires SSO, and says to use SSO", async () => {
    mockIsSsoRequired.mockResolvedValue(true);
    const { res, redirect } = createResponse();

    await getHandler("/google/sign-in")(
      { query: {}, headers: {} } as unknown as ExpressRequest,
      res,
    );

    expect(redirect).not.toHaveBeenCalled();
    expect(CookieUtil.setCookie).not.toHaveBeenCalled();
    expect(renderedTitle()).toBe("Sign in with SSO instead.");
    expect(renderedMessage()).toBe(SSO_REQUIRED_SIGN_IN_MESSAGE);
  });

  it("starts no sign-in when the rule cannot be read", async () => {
    mockIsSsoRequired.mockRejectedValue(new Error("connection terminated"));
    const { res, redirect } = createResponse();

    await getHandler("/google/sign-in")(
      { query: {}, headers: {} } as unknown as ExpressRequest,
      res,
    );

    expect(redirect).not.toHaveBeenCalled();
    expect(CookieUtil.setCookie).not.toHaveBeenCalled();
    expect(renderedTitle()).toBe("We could not sign you in with Google.");
  });

  it("is not offered by a server without a Google OAuth client", async () => {
    mockGoogleClientId = null;
    const { res, redirect } = createResponse();

    await getHandler("/google/sign-in")(
      { query: {}, headers: {} } as unknown as ExpressRequest,
      res,
    );

    expect(redirect).not.toHaveBeenCalled();
    expect(CookieUtil.setCookie).not.toHaveBeenCalled();
    expect(renderedTitle()).toBe("Sign in with Google is not available.");
  });
});

describe("GET /google/callback", () => {
  let completeSignIn: jest.SpyInstance;

  beforeEach(() => {
    jest.clearAllMocks();

    completeSignIn = jest
      .spyOn(GoogleSignInClient.prototype, "completeSignIn")
      .mockResolvedValue(IDENTITY);

    mocked(CookieUtil.getCookieFromExpressRequest).mockReturnValue(
      JSON.stringify(STATE),
    );
    mocked(UserSessionService.createSession).mockResolvedValue({
      session: { id: ObjectID.generate() },
      refreshToken: "refresh-token",
      refreshTokenExpiresAt: new Date(),
    });
    mocked(DatabaseConfig.shouldDisableSignup).mockResolvedValue(false);
    mocked(UserService.isAwaitingFirstAccount).mockResolvedValue(false);
    mockIsSsoRequired.mockResolvedValue(false);
    setTestBillingEnabled(false);
  });

  afterEach(() => {
    completeSignIn.mockRestore();
    setTestBillingEnabled(false);
  });

  const runCallback: (
    query?: Record<string, string>,
  ) => Promise<FakeResponse> = async (
    query?: Record<string, string>,
  ): Promise<FakeResponse> => {
    const response: FakeResponse = createResponse();

    await getHandler("/google/callback")(
      callbackRequest(
        query || { code: "authorization-code", state: STATE["state"]! },
      ),
      response.res,
    );

    return response;
  };

  it("signs in the verified user with the account's address, and ends on the dashboard", async () => {
    const user: User = existingUser();
    mocked(UserService.findOneBy).mockResolvedValue(user);

    const { redirect, clearCookie } = await runCallback();

    expect(completeSignIn).toHaveBeenCalledWith({
      code: "authorization-code",
      codeVerifier: STATE["codeVerifier"],
      nonce: STATE["nonce"],
    });
    expect(UserService.findOneBy).toHaveBeenCalledWith(
      expect.objectContaining({ query: { email: IDENTITY.email } }),
    );
    expect(UserSessionService.createSession).toHaveBeenCalledWith(
      expect.objectContaining({
        userId: user.id,
        isGlobalLogin: true,
        // The audit log names how they signed in (SessionSignIn).
        signIn: { method: SignInMethod.Google },
      }),
    );
    expect(CookieUtil.setUserCookie).toHaveBeenCalledWith(
      expect.objectContaining({ user: user, isGlobalLogin: true }),
    );
    expect(redirect).toHaveBeenCalledWith("/dashboard");

    // The state cookie is spent whatever happens.
    expect(clearCookie).toHaveBeenCalledWith(
      "oneuptime-google-sign-in",
      expect.objectContaining({ path: "/identity/google" }),
    );
    expect(Response.render).not.toHaveBeenCalled();
  });

  it("finishes nothing where the server has no Google OAuth client", async () => {
    mockGoogleClientId = null;
    mocked(UserService.findOneBy).mockResolvedValue(existingUser());

    const { redirect } = await runCallback();

    expect(renderedTitle()).toBe("Sign in with Google is not available.");
    expect(completeSignIn).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
    expect(redirect).not.toHaveBeenCalled();
  });

  /*
   * Turned on while the person was at Google: the sign-in finishes nowhere,
   * not even for an account that exists - and Google is not asked who it is.
   */
  it("signs nobody in, nor makes an account, while the server requires SSO", async () => {
    mockIsSsoRequired.mockResolvedValue(true);
    mocked(UserService.findOneBy).mockResolvedValue(existingUser());

    const { redirect, clearCookie } = await runCallback();

    expect(renderedTitle()).toBe("Sign in with SSO instead.");
    expect(completeSignIn).not.toHaveBeenCalled();
    expect(UserService.findOneBy).not.toHaveBeenCalled();
    expect(UserService.createByEmail).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
    expect(CookieUtil.setUserCookie).not.toHaveBeenCalled();
    expect(redirect).not.toHaveBeenCalled();
    // The state cookie is still spent.
    expect(clearCookie).toHaveBeenCalledWith(
      "oneuptime-google-sign-in",
      expect.objectContaining({ path: "/identity/google" }),
    );
  });

  it("signs nobody in when the rule cannot be read", async () => {
    mockIsSsoRequired.mockRejectedValue(new Error("connection terminated"));
    mocked(UserService.findOneBy).mockResolvedValue(existingUser());

    await runCallback();

    expect(renderedTitle()).toBe("We could not sign you in with Google.");
    expect(completeSignIn).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
  });

  it("refuses a callback whose state does not match the one it sent, without asking Google", async () => {
    for (const query of [
      { code: "authorization-code", state: "someone-elses-state" },
      { code: "authorization-code" },
      { state: STATE["state"]! },
    ]) {
      jest.clearAllMocks();
      await runCallback(query as Record<string, string>);

      expect(renderedTitle()).toBe("Your sign-in expired.");
      expect(renderedMessage()).toBe(
        "Please start signing in with Google again.",
      );
    }

    jest.clearAllMocks();
    mocked(CookieUtil.getCookieFromExpressRequest).mockReturnValue(undefined);
    await runCallback();
    expect(renderedTitle()).toBe("Your sign-in expired.");

    jest.clearAllMocks();
    mocked(CookieUtil.getCookieFromExpressRequest).mockReturnValue("not json");
    await runCallback();
    expect(renderedTitle()).toBe("Your sign-in expired.");

    /*
     * Microsoft's state cookie is not Google's: a callback that carries only
     * the other provider's sign-in finds no state of its own.
     */
    jest.clearAllMocks();
    mocked(CookieUtil.getCookieFromExpressRequest).mockImplementation(
      (_req: unknown, name: string): string | undefined => {
        return name === "oneuptime-microsoft-sign-in"
          ? JSON.stringify(STATE)
          : undefined;
      },
    );
    await runCallback();
    expect(renderedTitle()).toBe("Your sign-in expired.");

    expect(completeSignIn).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
  });

  it("says so when the person cancelled at Google", async () => {
    await runCallback({ error: "access_denied", state: STATE["state"]! });

    expect(renderedTitle()).toBe("Sign in was cancelled.");
    expect(renderedMessage()).toMatch(/^Google did not sign you in\./);
    expect(completeSignIn).not.toHaveBeenCalled();
  });

  it("asks a user with a second factor, or a master admin, for their password instead", async () => {
    for (const user of [
      existingUser({ enableTwoFactorAuth: true }),
      existingUser({ isMasterAdmin: true }),
    ]) {
      jest.clearAllMocks();
      mocked(UserService.findOneBy).mockResolvedValue(user);

      await runCallback();

      expect(renderedTitle()).toBe("Please sign in with your password.");
      expect(renderedMessage()).toMatch(/rather than with Google\.$/);
      expect(UserSessionService.createSession).not.toHaveBeenCalled();
      expect(CookieUtil.setUserCookie).not.toHaveBeenCalled();
    }
  });

  it("does not sign in a blocked user", async () => {
    mocked(UserService.findOneBy).mockResolvedValue(
      existingUser({ isBlocked: true }),
    );

    await runCallback();

    expect(renderedTitle()).toBe("Account blocked.");
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
  });

  it("sends an account nobody verified a verification link, instead of signing into it", async () => {
    const unverified: User = existingUser({ isEmailVerified: false });
    mocked(UserService.findOneBy).mockResolvedValue(unverified);

    await runCallback();

    expect(AuthenticationEmail.sendVerificationEmail).toHaveBeenCalledWith(
      unverified,
    );
    expect(renderedTitle()).toBe("Email not verified.");
    expect(UserService.updateOneById).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
  });

  it("creates a verified user for a new address where sign-up is open", async () => {
    const created: User = existingUser();

    mocked(UserService.findOneBy).mockResolvedValue(null);
    mocked(UserService.createByEmail).mockResolvedValue(created);
    mocked(UserService.findOneById).mockResolvedValue(created);

    const { redirect } = await runCallback();

    expect(UserService.createByEmail).toHaveBeenCalledWith(
      expect.objectContaining({
        email: IDENTITY.email,
        isEmailVerified: true,
        generateRandomPassword: true,
      }),
    );
    expect(
      (
        mocked(UserService.createByEmail).mock.calls[0]![0] as {
          name?: { toString: () => string };
        }
      ).name?.toString(),
    ).toBe("Ada Lovelace");
    expect(UserSessionService.createSession).toHaveBeenCalled();
    // A new account is a sign-up, which the Dashboard reports.
    expect(redirect).toHaveBeenCalledWith("/dashboard?signed_up_with=google");
  });

  it("creates a user without a name when Google shares none", async () => {
    const created: User = existingUser();

    completeSignIn.mockResolvedValue({ ...IDENTITY, name: null });
    mocked(UserService.findOneBy).mockResolvedValue(null);
    mocked(UserService.createByEmail).mockResolvedValue(created);
    mocked(UserService.findOneById).mockResolvedValue(created);

    await runCallback();

    expect(UserService.createByEmail).toHaveBeenCalledWith(
      expect.objectContaining({ email: IDENTITY.email, name: undefined }),
    );
  });

  describe("the attribution a new account arrived with", () => {
    const ATTRIBUTION: Record<string, unknown> = {
      utm: { utmSource: "google", utmMedium: "cpc", utmCampaign: "brand" },
      clickIds: { gclid: "paid-click" },
      firstTouch: { utmSource: "linkedin" },
    };

    const withAttributionCookie: (value: string | undefined) => void = (
      value: string | undefined,
    ): void => {
      mocked(CookieUtil.getCookieFromExpressRequest).mockImplementation(
        (_req: unknown, name: string): string | undefined => {
          return name === "oneuptime-sign-in-attribution"
            ? value
            : JSON.stringify(STATE);
        },
      );
    };

    const withNewAccount: () => void = (): void => {
      const created: User = existingUser();

      mocked(UserService.findOneBy).mockResolvedValue(null);
      mocked(UserService.createByEmail).mockResolvedValue(created);
      mocked(UserService.findOneById).mockResolvedValue(created);
    };

    it("puts it on the new user", async () => {
      withAttributionCookie(JSON.stringify(ATTRIBUTION));
      withNewAccount();

      await runCallback();

      expect(UserService.createByEmail).toHaveBeenCalledWith(
        expect.objectContaining({ attribution: ATTRIBUTION }),
      );
    });

    it("spends the cookie, on the path every provider's button writes it", async () => {
      withAttributionCookie(JSON.stringify(ATTRIBUTION));
      withNewAccount();

      const { clearCookie } = await runCallback();

      expect(clearCookie).toHaveBeenCalledWith(
        "oneuptime-sign-in-attribution",
        expect.objectContaining({ path: "/identity" }),
      );
    });

    it.each([undefined, "not json", "null", '{"clickIds":"x"}'])(
      "signs the person in all the same with %p for a cookie",
      async (value: string | undefined) => {
        withAttributionCookie(value);
        withNewAccount();

        const { redirect } = await runCallback();

        expect(UserService.createByEmail).toHaveBeenCalledWith(
          expect.objectContaining({ attribution: undefined }),
        );
        expect(UserSessionService.createSession).toHaveBeenCalled();
        expect(redirect).toHaveBeenCalledWith(
          "/dashboard?signed_up_with=google",
        );
      },
    );

    it("changes nothing on an account that already exists, and reports no sign-up", async () => {
      withAttributionCookie(JSON.stringify(ATTRIBUTION));
      mocked(UserService.findOneBy).mockResolvedValue(existingUser());

      const { redirect } = await runCallback();

      expect(UserService.createByEmail).not.toHaveBeenCalled();
      expect(UserService.updateOneById).not.toHaveBeenCalled();
      expect(redirect).toHaveBeenCalledWith("/dashboard");
    });
  });

  /*
   * OneUptime Cloud makes no account at a disposable email service
   * (Server/Utils/DisposableEmailDomain): a Google account can be made for
   * any address, a disposable one too.
   */
  it("creates no one at a disposable email service on OneUptime Cloud, and says to use another address", async () => {
    setTestBillingEnabled(true);
    completeSignIn.mockResolvedValue({
      ...IDENTITY,
      email: new Email("p68349861beo8vx@euploading.com"),
    });
    mocked(UserService.findOneBy).mockResolvedValue(null);

    await runCallback();

    expect(renderedTitle()).toBe("Use a different email address.");
    expect(renderedMessage()).toBe(DISPOSABLE_EMAIL_SIGN_UP_MESSAGE);
    expect(UserService.createByEmail).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
  });

  /*
   * No server makes an account at an email domain its master admin blocked
   * (Server/Utils/EmailDomainBlocklist), a self-hosted one too.
   */
  it("creates no one at a domain the master admin blocked, and says to use another address", async () => {
    setTestBillingEnabled(false);
    mocked(DatabaseConfig.getBlockedEmailDomains).mockResolvedValueOnce(
      "blocked-mail.test",
    );
    completeSignIn.mockResolvedValue({
      ...IDENTITY,
      email: new Email("someone@blocked-mail.test"),
    });
    mocked(UserService.findOneBy).mockResolvedValue(null);

    await runCallback();

    expect(renderedTitle()).toBe("Use a different email address.");
    expect(renderedMessage()).toBe(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE);
    expect(UserService.createByEmail).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
  });

  it("still signs in an account that already has such an address on OneUptime Cloud", async () => {
    setTestBillingEnabled(true);
    completeSignIn.mockResolvedValue({
      ...IDENTITY,
      email: new Email("someone@euploading.com"),
    });
    mocked(UserService.findOneBy).mockResolvedValue(existingUser());

    const { redirect } = await runCallback();

    expect(UserService.createByEmail).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).toHaveBeenCalled();
    expect(redirect).toHaveBeenCalledWith("/dashboard");
  });

  it("creates an account at a disposable address on a self-hosted server, as any other", async () => {
    const created: User = existingUser();

    completeSignIn.mockResolvedValue({
      ...IDENTITY,
      email: new Email("someone@euploading.com"),
    });
    mocked(UserService.findOneBy).mockResolvedValue(null);
    mocked(UserService.createByEmail).mockResolvedValue(created);
    mocked(UserService.findOneById).mockResolvedValue(created);

    await runCallback();

    expect(UserService.createByEmail).toHaveBeenCalledTimes(1);
    expect(UserSessionService.createSession).toHaveBeenCalled();
  });

  it("creates no one where sign-up is closed", async () => {
    mocked(UserService.findOneBy).mockResolvedValue(null);
    mocked(DatabaseConfig.shouldDisableSignup).mockResolvedValue(true);

    await runCallback();

    expect(renderedTitle()).toBe("Sign up is disabled.");
    expect(UserService.createByEmail).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
  });

  /*
   * #12837: a self-hosted server's first account becomes its admin, and
   * only the setup link the install printed creates it. This sign-in
   * carries no setup token.
   */
  it("creates no one on a self-hosted server that has no account yet, and says to create the admin account first", async () => {
    mocked(UserService.findOneBy).mockResolvedValue(null);
    mocked(UserService.isAwaitingFirstAccount).mockResolvedValue(true);

    await runCallback();

    expect(renderedTitle()).toBe("Create the admin account first.");
    expect(renderedMessage()).toBe(
      getFirstAdminProviderSignInMessage("Google"),
    );
    expect(renderedMessage()).toMatch(/with Google\.$/);
    expect(UserService.createByEmail).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
  });

  it("shows the person Google's refusal in words meant for them", async () => {
    completeSignIn.mockRejectedValue(
      new GoogleSignInError(
        "Google is not authoritative for the email address in this ID token (no hd, and not a Gmail address).",
        "Your Google account uses an email address from another provider, which Google cannot confirm is still yours, so OneUptime cannot sign you in with it. Please sign in with your email and password.",
      ),
    );

    await runCallback();

    expect(renderedTitle()).toBe("We could not sign you in with Google.");
    expect(renderedMessage()).toMatch(/cannot confirm is still yours/);
    expect(renderedMessage()).not.toMatch(/authoritative|hd/);
    expect(UserService.findOneBy).not.toHaveBeenCalled();
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
  });

  it("keeps any other error's words to itself", async () => {
    completeSignIn.mockRejectedValue(new Error("socket hang up"));

    await runCallback();

    expect(renderedTitle()).toBe("We could not sign you in with Google.");
    expect(renderedMessage()).toBe(
      "Something went wrong. Please try again, or sign in with your email and password.",
    );
    expect(UserSessionService.createSession).not.toHaveBeenCalled();
  });
});

/*
 * Sign In Again through Google (#10217). Google cannot be asked to ask
 * again; it is asked to say when the person signed in, and the sign-in
 * confirms the session only when that is after it sent them to Google.
 */
describe("Sign In Again through Google", () => {
  const SECOND_IN_MS: number = 1000;

  beforeEach(() => {
    jest.clearAllMocks();
    mockIsSsoRequired.mockResolvedValue(false);
  });

  it("asks Google to say when the person signed in, and keeps when it sent them, signed with the state", async () => {
    const { res, redirect } = createResponse();
    const before: number = Date.now();

    await getHandler("/google/sign-in")(
      {
        query: { [REAUTHENTICATE_QUERY_PARAM]: "true" },
        headers: {},
      } as unknown as ExpressRequest,
      res,
    );

    const authorizationUrl: URL = new URL(redirect.mock.calls[0]![0] as string);
    expect(JSON.parse(authorizationUrl.searchParams.get("claims")!)).toEqual({
      id_token: { auth_time: { essential: true } },
    });

    const stored: Record<string, unknown> = JSON.parse(
      mocked(CookieUtil.setCookie).mock.calls[0]![2] as string,
    );
    expect(stored["signInAgainRequestedAt"]).toBeGreaterThanOrEqual(before);
    expect(stored["signInAgainRequestedAt"]).toBeLessThanOrEqual(Date.now());
  });

  it("any other sign-in asks for nothing more, and keeps nothing of it", async () => {
    const { res, redirect } = createResponse();

    await getHandler("/google/sign-in")(
      { query: {}, headers: {} } as unknown as ExpressRequest,
      res,
    );

    expect(
      new URL(redirect.mock.calls[0]![0] as string).searchParams.has("claims"),
    ).toBe(false);
    expect(
      JSON.parse(mocked(CookieUtil.setCookie).mock.calls[0]![2] as string)[
        "signInAgainRequestedAt"
      ],
    ).toBeNull();
  });

  describe("its callback", () => {
    let completeSignIn: jest.SpyInstance;

    beforeEach(() => {
      mocked(UserSessionService.createSession).mockResolvedValue({
        session: { id: ObjectID.generate() },
        refreshToken: "refresh-token",
        refreshTokenExpiresAt: new Date(),
      });
      mocked(DatabaseConfig.shouldDisableSignup).mockResolvedValue(false);
      mocked(UserService.findOneBy).mockResolvedValue(existingUser());
    });

    afterEach(() => {
      completeSignIn.mockRestore();
    });

    // Signs in through Google, sent there by Sign In Again `sentSecondsAgo`.
    const signInAgainOutcome: (data: {
      sentSecondsAgo: number | null;
      authenticatedAt: Date | null;
    }) => Promise<unknown> = async (data: {
      sentSecondsAgo: number | null;
      authenticatedAt: Date | null;
    }): Promise<unknown> => {
      completeSignIn = jest
        .spyOn(GoogleSignInClient.prototype, "completeSignIn")
        .mockResolvedValue({
          ...IDENTITY,
          authenticatedAt: data.authenticatedAt,
        });

      mocked(CookieUtil.getCookieFromExpressRequest).mockReturnValue(
        JSON.stringify({
          ...STATE,
          signInAgainRequestedAt:
            data.sentSecondsAgo === null
              ? null
              : Date.now() - data.sentSecondsAgo * SECOND_IN_MS,
        }),
      );

      const { res, redirect } = createResponse();

      await getHandler("/google/callback")(
        callbackRequest({ code: "authorization-code", state: STATE["state"]! }),
        res,
      );

      // Signed in either way: Google vouched for them.
      expect(redirect).toHaveBeenCalledWith("/dashboard");

      const created: { signIn: { method: string; signInAgain?: unknown } } =
        mocked(UserSessionService.createSession).mock.calls[0]![0] as {
          signIn: { method: string; signInAgain?: unknown };
        };

      expect(created.signIn.method).toBe(SignInMethod.Google);

      return created.signIn.signInAgain;
    };

    it("a Google sign-in after the person was sent there confirms the session from then", async () => {
      const authenticatedAt: Date = new Date(Date.now() - 5 * SECOND_IN_MS);

      expect(
        await signInAgainOutcome({
          sentSecondsAgo: 30,
          authenticatedAt: authenticatedAt,
        }),
      ).toEqual({ reauthenticatedAt: authenticatedAt });
    });

    it("Google's session from this morning, which it signed them in with, confirms nothing", async () => {
      expect(
        await signInAgainOutcome({
          sentSecondsAgo: 30,
          authenticatedAt: new Date(Date.now() - 3 * 60 * 60 * SECOND_IN_MS),
        }),
      ).toEqual({ refusal: SignInAgainRefusal.ReusedSession });
    });

    it("without Session age claims Google does not say when: refused for that", async () => {
      expect(
        await signInAgainOutcome({ sentSecondsAgo: 30, authenticatedAt: null }),
      ).toEqual({ refusal: SignInAgainRefusal.NoSignInTime });
    });

    it("a sign-in Sign In Again did not start keeps nothing of it", async () => {
      expect(
        await signInAgainOutcome({
          sentSecondsAgo: null,
          authenticatedAt: new Date(),
        }),
      ).toBeUndefined();
    });
  });
});
