import {
  buildRequest,
  buildResponse,
  createMockIdentityRouter,
  MockIdentityRouter,
  RouteHandler,
} from "./IdentityRouterTestUtil";
import User from "Common/Models/DatabaseModels/User";
import UserTotpAuth from "Common/Models/DatabaseModels/UserTotpAuth";
import UserWebAuthn from "Common/Models/DatabaseModels/UserWebAuthn";
import Email from "Common/Types/Email";
import Exception from "Common/Types/Exception/Exception";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { SSO_REQUIRED_SIGN_IN_MESSAGE } from "Common/Types/SSO/SignInMethods";
import { SSO_MANAGED_SIGN_IN_MESSAGE } from "Common/Types/SSO/SsoManagedSignIn";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { beforeEach, describe, expect, it } from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * EVERY SIGN-IN, FOR EVERY ACCOUNT THESE CHANGES TOUCH (#9666, #9688, #9763).
 *
 * None of these issues changes who signs in, and this holds that, for every
 * combination of:
 *
 *   - the server requiring single sign-on, or not;
 *   - a master admin, or not;
 *   - two-factor authentication off, on with a second step set up, or on
 *     with none - the state a master admin's requirement creates, and the
 *     one the profile used to let anybody switch on (#9666);
 *   - the person's projects (#9763): none; all requiring SSO and managing
 *     sign-in with it; and those, plus one that does not require SSO or one
 *     that requires it without managing sign-in;
 *
 * through a password (POST /login) and a passkey (POST /passkey-login),
 * driven through their real handlers with the real rules (SsoRequiredSignIn,
 * SsoManagedSignIn) and only the server's setting, the person's memberships
 * and the account's rows stood in:
 *
 *   - while SSO is required, nobody but a master admin signs in without it,
 *     however their two-factor authentication stands - so a password or a
 *     passkey somebody set before is dormant, as SsoManagedSignIn says, and
 *     no challenge or enrolment is started for them;
 *   - a master admin is never kept out, while SSO is required or not: a
 *     password with nothing else signs in, one with a second step is asked
 *     for it, and one required to use it with nothing set up is walked
 *     through enrolment - never refused;
 *   - an account switched on with nothing set up is walked through
 *     enrolment, not locked out - the profile now says "Setup needed"
 *     about it, never "Enabled";
 *   - a passkey is a sign-in of its own, with no second step after it;
 *   - projects that manage sign-in with SSO change no sign-in: a password
 *     still signs their people in, and a second step set up before still
 *     works. Only an enrolment - a new second step - is refused for someone
 *     whose every project manages sign-in, with "sign in with SSO" rather
 *     than an app of their choosing; one project that does not, or a
 *     master admin, keeps the enrolment as it was.
 * ---------------------------------------------------------------------------
 */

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

// The passkey routes hold a request to the server's own origin.
jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    Host: "oneuptime.example.com",
    HttpProtocol: "https://",
  };
});

/*
 * The server's Require SSO to Sign In, and whether it requires two-factor
 * authentication of every master admin (#13125).
 */
const getRequireSsoForLogin: jest.Mock = jest.fn();
const getRequireTwoFactorAuthForMasterAdmins: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: {
      getRequireSsoForLogin: (...args: Array<unknown>): unknown => {
        return getRequireSsoForLogin(...args);
      },
      getRequireTwoFactorAuthForMasterAdmins: (
        ...args: Array<unknown>
      ): unknown => {
        return getRequireTwoFactorAuthForMasterAdmins(...args);
      },
    },
  };
});

const PASSWORD: string = "correct horse battery staple";
const USER_EMAIL: string = "ada@example.com";
const USER_ID: string = "57575757-5757-4575-8575-575757575757";
const ORIGIN: string = "https://oneuptime.example.com";
const PASSKEY_COOKIE: string = "oneuptime-passkey-login";
const CHALLENGE_ID: string = "d".repeat(43);
const PENDING_ENROLMENT_ID: string = "58585858-5858-4585-8585-585858585858";

// The user row as Postgres holds it; each lookup hands back what it selected.
let storedRow: Record<string, unknown> = {};

function projectOntoSelect(select: Record<string, unknown>): User {
  const user: User = new User();

  for (const column of Object.keys(select)) {
    if (select[column] && storedRow[column] !== undefined) {
      (user as unknown as Record<string, unknown>)[column] = storedRow[column];
    }
  }

  return user;
}

jest.mock("Common/Server/Services/UserService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: (data: { select: Record<string, unknown> }): unknown => {
        return Promise.resolve(projectOntoSelect(data.select));
      },
      findOneById: (data: { select: Record<string, unknown> }): unknown => {
        return Promise.resolve(projectOntoSelect(data.select));
      },
      verifyHashedColumnValue: (data: {
        plainValue: string;
      }): Promise<boolean> => {
        return Promise.resolve(data.plainValue === PASSWORD);
      },
      updateOneBy: jest.fn(),
      updateOneById: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/UserRegistrationToken", () => {
  return { __esModule: true, default: { consumeRegistrationToken: jest.fn() } };
});

jest.mock("Common/Server/Services/EmailVerificationTokenService", () => {
  return {
    __esModule: true,
    default: { findOneBy: jest.fn(), create: jest.fn() },
  };
});

/*
 * The person's memberships and their projects' sign-in rules: what the real
 * SsoManagedSignIn reads (#9763) when somebody sets up a second step.
 */
const teamMemberFindBy: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/TeamMemberService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      findBy: (...args: Array<unknown>): unknown => {
        return teamMemberFindBy(...args);
      },
    },
  };
});

const projectFindBy: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      findBy: (...args: Array<unknown>): unknown => {
        return projectFindBy(...args);
      },
    },
  };
});

jest.mock("Common/Server/Services/AccessTokenService", () => {
  return {
    __esModule: true,
    default: { refreshUserAllPermissions: jest.fn() },
  };
});

// Authenticator apps: the verified ones (findBy), a pending enrolment (findOneBy, create).
const totpFindBy: jest.Mock = jest.fn();
const totpFindOneBy: jest.Mock = jest.fn();
const totpCreate: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/UserTotpAuthService", () => {
  return {
    __esModule: true,
    default: {
      findBy: (...args: Array<unknown>): unknown => {
        return totpFindBy(...args);
      },
      findOneBy: (...args: Array<unknown>): unknown => {
        return totpFindOneBy(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return totpCreate(...args);
      },
      updateOneById: jest.fn(),
      deleteBy: jest.fn(),
    },
  };
});

// Security keys and passkeys: the verified ones (findBy), and a passkey's sign-in.
const webAuthnFindBy: jest.Mock = jest.fn();
const verifyPasskeyAuthentication: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/UserWebAuthnService", () => {
  return {
    __esModule: true,
    default: {
      findBy: (...args: Array<unknown>): unknown => {
        return webAuthnFindBy(...args);
      },
      verifyAuthentication: jest.fn(),
      verifyPasskeyAuthentication: (...args: Array<unknown>): unknown => {
        return verifyPasskeyAuthentication(...args);
      },
    },
  };
});

jest.mock("Common/Server/Services/MobilePasskeyLoginService", () => {
  return {
    __esModule: true,
    default: {
      validateRequest: jest.fn(),
      storeChallengeContext: jest.fn(),
      consumeChallengeContext: (): Promise<null> => {
        return Promise.resolve(null);
      },
      createAuthorizationCode: jest.fn(),
      exchangeAuthorizationCode: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/UserTwoFactorBackupCodeService", () => {
  return {
    __esModule: true,
    default: {
      countUnusedForUser: (): Promise<number> => {
        return Promise.resolve(10);
      },
      consumeCode: jest.fn(),
      generateForUserIfNone: jest.fn(),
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
      revokeAllSessionsByUserId: jest.fn(),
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
        return Promise.resolve(false);
      },
      getHost: (): Promise<unknown> => {
        return Promise.resolve({
          toString: (): string => {
            return "oneuptime.example.com";
          },
        });
      },
      getHttpProtocol: (): Promise<unknown> => {
        return Promise.resolve({
          toString: (): string => {
            return "https://";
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
      setCookie: jest.fn(),
      getRefreshTokenFromExpressRequest: (): undefined => {
        return undefined;
      },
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

jest.mock("Common/Server/Utils/JsonWebToken", () => {
  return {
    __esModule: true,
    default: {
      sign: (): string => {
        return "signed-token";
      },
      signUserLoginToken: (): string => {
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
      sendTwoFactorBackupCodeUsedEmail: jest.fn(),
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
      sendEntityResponse: (...args: Array<unknown>): unknown => {
        return sendEntityResponse(...args);
      },
      sendJsonObjectResponse: jest.fn(),
      sendEmptySuccessResponse: jest.fn(),
      setNoCacheHeaders: jest.fn(),
    },
  };
});

// Importing the router registers every handler on the mock router above.
import "../../../FeatureSet/Identity/API/Authentication";

enum TwoFactor {
  Off = "off",
  OnWithASecondStep = "on, with an authenticator app",
  OnWithNothingSetUp = "on, with nothing set up",
}

enum Outcome {
  SignedIn = "signed in",
  AskedForTheSecondStep = "asked for the second step",
  WalkedThroughEnrolment = "walked through enrolment",
  RefusedForSso = "refused: sign in with SSO",
  RefusedSsoManagesSignIn = "refused an enrolment: SSO manages the sign-in",
}

// The person's projects (#9763).
enum Projects {
  None = "in no project",
  EveryOneManages = "every project requires SSO and manages sign-in",
  PlusOneWithoutSso = "plus a project that does not require SSO",
  PlusOneNotManaging = "plus a project that requires SSO without managing sign-in",
}

const MANAGING_PROJECT_ID: string = "59595959-5959-4595-8595-595959595959";
const OTHER_PROJECT_ID: string = "5a5a5a5a-5a5a-45a5-85a5-5a5a5a5a5a5a";

type ProjectRow = {
  id: ObjectID;
  _id: string;
  name: string;
  requireSsoForLogin: boolean;
  manageSignInWithSso: boolean;
};

function projectRow(data: {
  id: string;
  name: string;
  requireSsoForLogin: boolean;
  manageSignInWithSso: boolean;
}): ProjectRow {
  return {
    id: new ObjectID(data.id),
    _id: data.id,
    name: data.name,
    requireSsoForLogin: data.requireSsoForLogin,
    manageSignInWithSso: data.manageSignInWithSso,
  };
}

// What the person's memberships and their projects' rules are, as read.
function storeProjects(projects: Projects): void {
  const rows: Array<ProjectRow> = [];

  if (projects !== Projects.None) {
    rows.push(
      projectRow({
        id: MANAGING_PROJECT_ID,
        name: "Acme",
        requireSsoForLogin: true,
        manageSignInWithSso: true,
      }),
    );
  }

  if (projects === Projects.PlusOneWithoutSso) {
    rows.push(
      projectRow({
        id: OTHER_PROJECT_ID,
        name: "Side project",
        requireSsoForLogin: false,
        manageSignInWithSso: false,
      }),
    );
  }

  if (projects === Projects.PlusOneNotManaging) {
    rows.push(
      projectRow({
        id: OTHER_PROJECT_ID,
        name: "Partner",
        requireSsoForLogin: true,
        manageSignInWithSso: false,
      }),
    );
  }

  // One membership per team: two teams in a project are one project.
  teamMemberFindBy.mockResolvedValue(
    rows.flatMap((row: ProjectRow) => {
      return [{ projectId: row.id }, { projectId: row.id }];
    }),
  );
  projectFindBy.mockResolvedValue(rows);
}

type Answer = { error: Error | null };

async function invoke(
  uri: string,
  body: unknown,
  cookies: Record<string, string> = {},
): Promise<Answer> {
  const handler: RouteHandler = mockRouter.match("post", uri);
  const req: ExpressRequest = buildRequest(body, {
    headers: { origin: ORIGIN },
  });
  (req as unknown as { cookies: Record<string, string> }).cookies = cookies;
  const res: ExpressResponse = buildResponse();

  let error: Error | null = null;

  await handler(req, res, ((err?: Error): void => {
    if (err) {
      error = err;
    }
  }) as unknown as NextFunction);

  return { error };
}

function storeAccount(data: {
  isMasterAdmin: boolean;
  twoFactor: TwoFactor;
}): void {
  storedRow = {
    _id: USER_ID,
    email: new Email(USER_EMAIL),
    name: "Ada Lovelace",
    password: "stored-hash",
    passwordSalt: "stored-salt",
    isEmailVerified: true,
    isMasterAdmin: data.isMasterAdmin,
    isBlocked: false,
    enableTwoFactorAuth: data.twoFactor !== TwoFactor.Off,
    timezone: null,
  };

  // The verified authenticator apps a sign-in's second step can ask for.
  totpFindBy.mockResolvedValue(
    data.twoFactor === TwoFactor.OnWithASecondStep
      ? [{ _id: ObjectID.generate().toString(), name: "1Password" }]
      : [],
  );
}

// What the answer said, whichever way it came.
function outcome(answer: Answer): Outcome | string {
  const sentError: Exception | undefined = (
    sendErrorResponse.mock.calls[0] as Array<unknown> | undefined
  )?.[2] as Exception | undefined;
  const error: Error | undefined = sentError || answer.error || undefined;

  if (error) {
    if (error.message === SSO_REQUIRED_SIGN_IN_MESSAGE) {
      return Outcome.RefusedForSso;
    }

    return error.message === SSO_MANAGED_SIGN_IN_MESSAGE
      ? Outcome.RefusedSsoManagesSignIn
      : `refused: ${error.message}`;
  }

  const miscData: JSONObject =
    ((
      (sendEntityResponse.mock.calls[0] as Array<unknown> | undefined)?.[4] as
        | JSONObject
        | undefined
    )?.["miscData"] as JSONObject | undefined) || {};

  if (miscData["twoFactorEnrolmentRequired"] === true) {
    return Outcome.WalkedThroughEnrolment;
  }

  if (Array.isArray(miscData["totpAuthList"])) {
    return Outcome.AskedForTheSecondStep;
  }

  if (typeof miscData["accessToken"] === "string") {
    return Outcome.SignedIn;
  }

  return "no answer";
}

// A session is handed out exactly when somebody is signed in.
function expectSessionIf(signedIn: boolean): void {
  expect(createSession).toHaveBeenCalledTimes(signedIn ? 1 : 0);
  expect(setUserCookie).toHaveBeenCalledTimes(signedIn ? 1 : 0);
}

beforeEach(() => {
  jest.clearAllMocks();

  getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(false);
  storeProjects(Projects.None);
  totpFindOneBy.mockResolvedValue(null);
  totpCreate.mockResolvedValue({
    id: new ObjectID(PENDING_ENROLMENT_ID),
    twoFactorOtpUrl:
      "otpauth://totp/OneUptime:ada%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=OneUptime",
  });
  webAuthnFindBy.mockResolvedValue([]);
  verifyPasskeyAuthentication.mockImplementation(() => {
    return Promise.resolve(projectOntoSelect({ _id: true }));
  });
  createSession.mockResolvedValue({
    session: { id: ObjectID.generate() },
    refreshToken: "refresh-token",
    refreshTokenExpiresAt: new Date(),
  });
});

type PasswordCase = {
  isSsoRequired: boolean;
  isMasterAdmin: boolean;
  twoFactor: TwoFactor;
  projects: Projects;
  expected: Outcome;
};

const PASSWORD_CASES: Array<PasswordCase> = [];

for (const isSsoRequired of [false, true]) {
  for (const isMasterAdmin of [false, true]) {
    for (const twoFactor of [
      TwoFactor.Off,
      TwoFactor.OnWithASecondStep,
      TwoFactor.OnWithNothingSetUp,
    ]) {
      for (const projects of [
        Projects.None,
        Projects.EveryOneManages,
        Projects.PlusOneWithoutSso,
        Projects.PlusOneNotManaging,
      ]) {
        let expected: Outcome;

        if (isSsoRequired && !isMasterAdmin) {
          expected = Outcome.RefusedForSso;
        } else if (twoFactor === TwoFactor.Off) {
          expected = Outcome.SignedIn;
        } else if (twoFactor === TwoFactor.OnWithASecondStep) {
          expected = Outcome.AskedForTheSecondStep;
        } else if (!isMasterAdmin && projects === Projects.EveryOneManages) {
          expected = Outcome.RefusedSsoManagesSignIn;
        } else {
          expected = Outcome.WalkedThroughEnrolment;
        }

        PASSWORD_CASES.push({
          isSsoRequired,
          isMasterAdmin,
          twoFactor,
          projects,
          expected,
        });
      }
    }
  }
}

describe("POST /login: a password, for every account", () => {
  it.each(PASSWORD_CASES)(
    "SSO required: $isSsoRequired, master admin: $isMasterAdmin, two-factor authentication $twoFactor, $projects -> $expected",
    async (testCase: PasswordCase) => {
      getRequireSsoForLogin.mockResolvedValue(testCase.isSsoRequired);
      storeAccount(testCase);
      storeProjects(testCase.projects);

      const answer: Answer = await invoke("/login", {
        data: {
          email: USER_EMAIL,
          password: { _type: "HashedString", value: PASSWORD },
        },
      });

      expect(outcome(answer)).toBe(testCase.expected);
      expectSessionIf(testCase.expected === Outcome.SignedIn);

      // A master admin is let through without the rule even being read.
      if (testCase.isMasterAdmin) {
        expect(getRequireSsoForLogin).not.toHaveBeenCalled();
        expect(teamMemberFindBy).not.toHaveBeenCalled();
      }

      // Somebody refused is never started on a challenge or an enrolment.
      if (testCase.expected === Outcome.RefusedForSso) {
        expect(totpFindBy).not.toHaveBeenCalled();
        expect(totpCreate).not.toHaveBeenCalled();
      }

      /*
       * Only setting up a second step asks the person's projects: a
       * password, and a second step already set up, sign in as they did.
       */
      expect(teamMemberFindBy.mock.calls.length > 0).toBe(
        !testCase.isMasterAdmin &&
          testCase.twoFactor === TwoFactor.OnWithNothingSetUp &&
          testCase.expected !== Outcome.RefusedForSso,
      );

      // An enrolment SSO refuses creates nothing for the person to scan.
      if (testCase.expected === Outcome.RefusedSsoManagesSignIn) {
        expect(totpCreate).not.toHaveBeenCalled();
        expect(totpFindOneBy).not.toHaveBeenCalled();
      }
    },
  );

  it("asks the person's every membership - an invitation not accepted yet included - and each project once", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    storeAccount({
      isMasterAdmin: false,
      twoFactor: TwoFactor.OnWithNothingSetUp,
    });
    storeProjects(Projects.PlusOneWithoutSso);

    await invoke("/login", {
      data: {
        email: USER_EMAIL,
        password: { _type: "HashedString", value: PASSWORD },
      },
    });

    const membershipQuery: Record<string, unknown> = (
      teamMemberFindBy.mock.calls[0]![0] as { query: Record<string, unknown> }
    ).query;

    expect(Object.keys(membershipQuery)).toEqual(["userId"]);
    expect(String(membershipQuery["userId"])).toBe(USER_ID);
    expect(projectFindBy).toHaveBeenCalledTimes(1);
  });

  /*
   * The rule is read on every sign-in, never kept: joining a project that
   * does not require SSO gives the enrolment back at once, and leaving it
   * takes it away at once.
   */
  it("follows the person's projects from one sign-in to the next", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    storeAccount({
      isMasterAdmin: false,
      twoFactor: TwoFactor.OnWithNothingSetUp,
    });

    const signIn: () => Promise<Answer> = (): Promise<Answer> => {
      sendErrorResponse.mockClear();
      sendEntityResponse.mockClear();

      return invoke("/login", {
        data: {
          email: USER_EMAIL,
          password: { _type: "HashedString", value: PASSWORD },
        },
      });
    };

    storeProjects(Projects.EveryOneManages);
    expect(outcome(await signIn())).toBe(Outcome.RefusedSsoManagesSignIn);

    storeProjects(Projects.PlusOneWithoutSso);
    expect(outcome(await signIn())).toBe(Outcome.WalkedThroughEnrolment);

    storeProjects(Projects.EveryOneManages);
    expect(outcome(await signIn())).toBe(Outcome.RefusedSsoManagesSignIn);
  });

  it("a projects' rule that cannot be read refuses the enrolment, and signs nobody in", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    storeAccount({
      isMasterAdmin: false,
      twoFactor: TwoFactor.OnWithNothingSetUp,
    });
    teamMemberFindBy.mockRejectedValue(new Error("connection refused"));

    const answer: Answer = await invoke("/login", {
      data: {
        email: USER_EMAIL,
        password: { _type: "HashedString", value: PASSWORD },
      },
    });

    expect(outcome(answer)).toBe("refused: connection refused");
    expect(totpCreate).not.toHaveBeenCalled();
    expectSessionIf(false);
  });

  it("an account on with nothing set up is handed a QR code to enrol, and nothing that signs it in", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    storeAccount({
      isMasterAdmin: false,
      twoFactor: TwoFactor.OnWithNothingSetUp,
    });

    await invoke("/login", {
      data: {
        email: USER_EMAIL,
        password: { _type: "HashedString", value: PASSWORD },
      },
    });

    const miscData: JSONObject = (
      sendEntityResponse.mock.calls[0]![4] as JSONObject
    )["miscData"] as JSONObject;

    expect(miscData["twoFactorAuthId"]).toBe(PENDING_ENROLMENT_ID);
    expect(String(miscData["twoFactorOtpUrl"])).toMatch(/^otpauth:\/\/totp\//);
    expect(miscData["accessToken"]).toBeUndefined();
    expectSessionIf(false);
  });
});

type PasskeyCase = {
  isSsoRequired: boolean;
  isMasterAdmin: boolean;
  twoFactor: TwoFactor;
  projects: Projects;
  expected: Outcome;
};

const PASSKEY_CASES: Array<PasskeyCase> = [];

for (const isSsoRequired of [false, true]) {
  for (const isMasterAdmin of [false, true]) {
    for (const twoFactor of [
      TwoFactor.Off,
      TwoFactor.OnWithASecondStep,
      TwoFactor.OnWithNothingSetUp,
    ]) {
      for (const projects of [Projects.None, Projects.EveryOneManages]) {
        PASSKEY_CASES.push({
          isSsoRequired,
          isMasterAdmin,
          twoFactor,
          projects,
          expected:
            isSsoRequired && !isMasterAdmin
              ? Outcome.RefusedForSso
              : Outcome.SignedIn,
        });
      }
    }
  }
}

describe("POST /passkey-login: a passkey, for every account", () => {
  it.each(PASSKEY_CASES)(
    "SSO required: $isSsoRequired, master admin: $isMasterAdmin, two-factor authentication $twoFactor, $projects -> $expected",
    async (testCase: PasskeyCase) => {
      getRequireSsoForLogin.mockResolvedValue(testCase.isSsoRequired);
      storeAccount(testCase);
      storeProjects(testCase.projects);

      const answer: Answer = await invoke(
        "/passkey-login",
        { credential: { id: "credential" } },
        { [PASSKEY_COOKIE]: CHALLENGE_ID },
      );

      expect(outcome(answer)).toBe(testCase.expected);
      expectSessionIf(testCase.expected === Outcome.SignedIn);
      // A passkey is a sign-in of its own: no second step, no enrolment.
      expect(totpFindBy).not.toHaveBeenCalled();
      expect(totpCreate).not.toHaveBeenCalled();
      // Projects that manage sign-in with SSO change no sign-in.
      expect(teamMemberFindBy).not.toHaveBeenCalled();
    },
  );
});

/*
 * THE SECOND STEP A REMOVAL LEAVES IS THE ONE A SIGN-IN ASKS FOR (#6652).
 *
 * While two-factor authentication is on, removing an authenticator app, a
 * security key or a passkey is refused when it is the last finished one,
 * and let through while another stays
 * (UserService.assertTwoFactorAuthKeepsASecondStep, held over HTTP by
 * Common's TwoFactorLastSecondStepOverHttp.test.ts). That keeps nobody out
 * only while a sign-in asks for whatever stayed: every finished
 * authenticator app, and every finished key whatever it was registered for
 * - a security key, a passkey, or a key from before purposes were recorded
 * - exactly the rows UserService.countVerifiedTwoFactorAuthMethods counts.
 * A sign-in that left one kind out would find nothing to ask for behind
 * the requirement, and hand the password's holder an enrolment instead.
 */
enum SecondStepLeft {
  AuthenticatorApp = "an authenticator app",
  SecurityKey = "a security key",
  Passkey = "a passkey",
  KeyOfOld = "a key with no recorded purpose",
}

const SECOND_STEPS_LEFT: Array<SecondStepLeft> = [
  SecondStepLeft.AuthenticatorApp,
  SecondStepLeft.SecurityKey,
  SecondStepLeft.Passkey,
  SecondStepLeft.KeyOfOld,
];

// The finished rows the sign-in reads, as the account's tables hold them.
function storeOnlySecondStepLeft(left: SecondStepLeft): string {
  const id: string = ObjectID.generate().toString();

  if (left === SecondStepLeft.AuthenticatorApp) {
    const app: UserTotpAuth = new UserTotpAuth();
    app._id = id;
    app.name = "Phone";
    totpFindBy.mockResolvedValue([app]);
    webAuthnFindBy.mockResolvedValue([]);
    return id;
  }

  const key: UserWebAuthn = new UserWebAuthn();
  key._id = id;
  key.name = "Work key";

  if (left !== SecondStepLeft.KeyOfOld) {
    key.isPasskey = left === SecondStepLeft.Passkey;
  }

  totpFindBy.mockResolvedValue([]);
  webAuthnFindBy.mockResolvedValue([key]);
  return id;
}

function idsIn(list: unknown): Array<string> {
  return (Array.isArray(list) ? list : []).map((row: unknown): string => {
    return String((row as JSONObject)["_id"]);
  });
}

describe("the second step a removal leaves is the one a sign-in asks for (#6652)", () => {
  it.each(SECOND_STEPS_LEFT)(
    "with only %s left, a password signs in to a challenge for it, never to an enrolment",
    async (left: SecondStepLeft) => {
      getRequireSsoForLogin.mockResolvedValue(false);
      storeAccount({
        isMasterAdmin: false,
        twoFactor: TwoFactor.OnWithNothingSetUp,
      });
      const id: string = storeOnlySecondStepLeft(left);

      const answer: Answer = await invoke("/login", {
        data: {
          email: USER_EMAIL,
          password: { _type: "HashedString", value: PASSWORD },
        },
      });

      expect(outcome(answer)).toBe(Outcome.AskedForTheSecondStep);
      expectSessionIf(false);
      // Nothing for the password's holder to scan.
      expect(totpCreate).not.toHaveBeenCalled();

      const miscData: JSONObject = (
        sendEntityResponse.mock.calls[0]![4] as JSONObject
      )["miscData"] as JSONObject;

      expect([
        ...idsIn(miscData["totpAuthList"]),
        ...idsIn(miscData["webAuthnList"]),
      ]).toEqual([id]);
    },
  );

  it("reads every finished second step of the account, and keys whatever they were registered for", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    storeAccount({
      isMasterAdmin: false,
      twoFactor: TwoFactor.OnWithNothingSetUp,
    });
    storeOnlySecondStepLeft(SecondStepLeft.Passkey);

    await invoke("/login", {
      data: {
        email: USER_EMAIL,
        password: { _type: "HashedString", value: PASSWORD },
      },
    });

    for (const read of [totpFindBy, webAuthnFindBy]) {
      const query: Record<string, unknown> = (
        read.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;

      // The account's finished rows, and no other condition: no purpose.
      expect(Object.keys(query).sort()).toEqual(["isVerified", "userId"]);
      expect(query["isVerified"]).toBe(true);
      expect(String(query["userId"])).toBe(USER_ID);
    }
  });
});

/*
 * TWO-FACTOR AUTHENTICATION REQUIRED OF EVERY MASTER ADMIN (#13125).
 *
 * While a master admin has it turned on (Admin Dashboard > Settings >
 * Authentication), a master admin's password asks for a second step exactly
 * as Require Two Factor Auth makes one person's ask: the app or key they
 * have set up, whether or not their own two-factor authentication is on,
 * and with nothing set up, a setup at sign-in - never a refusal. Turned
 * off, or for anyone else, every sign-in is as it was, and only a master
 * admin's sign-in whose own is off reads the switch. A master admin whose
 * account single sign-on made, with a password OneUptime generated, is left
 * out, as OneUptime Health leaves them out: their identity provider asks for
 * the second factor. A passkey is a sign-in of its own, with no second step
 * after it. A switch that cannot be read signs nobody in it might cover.
 */
enum OwnTwoFactor {
  OffWithNothingSetUp = "off, with nothing set up",
  OffWithAnAppSetUp = "off, with an authenticator app set up",
  OnWithASecondStep = "on, with an authenticator app",
  OnWithNothingSetUp = "on, with nothing set up",
}

const OWN_TWO_FACTOR_STORED_AS: Record<OwnTwoFactor, TwoFactor> = {
  [OwnTwoFactor.OffWithNothingSetUp]: TwoFactor.Off,
  [OwnTwoFactor.OffWithAnAppSetUp]: TwoFactor.Off,
  [OwnTwoFactor.OnWithASecondStep]: TwoFactor.OnWithASecondStep,
  [OwnTwoFactor.OnWithNothingSetUp]: TwoFactor.OnWithNothingSetUp,
};

type MasterAdminTwoFactorCase = {
  isRequiredOfMasterAdmins: boolean;
  isSsoRequired: boolean;
  isMasterAdmin: boolean;
  isPasswordGenerated: boolean;
  ownTwoFactor: OwnTwoFactor;
  expected: Outcome;
};

// The account of a case, as Postgres holds it, and what it has set up.
function storeAccountOf(testCase: {
  isMasterAdmin: boolean;
  isPasswordGenerated: boolean;
  ownTwoFactor: OwnTwoFactor;
}): void {
  storeAccount({
    isMasterAdmin: testCase.isMasterAdmin,
    twoFactor: OWN_TWO_FACTOR_STORED_AS[testCase.ownTwoFactor],
  });
  storedRow["isPasswordGenerated"] = testCase.isPasswordGenerated;

  if (testCase.ownTwoFactor === OwnTwoFactor.OffWithAnAppSetUp) {
    totpFindBy.mockResolvedValue([
      { _id: ObjectID.generate().toString(), name: "1Password" },
    ]);
  }
}

function isOwnTwoFactorOff(ownTwoFactor: OwnTwoFactor): boolean {
  return (
    ownTwoFactor === OwnTwoFactor.OffWithNothingSetUp ||
    ownTwoFactor === OwnTwoFactor.OffWithAnAppSetUp
  );
}

const MASTER_ADMIN_TWO_FACTOR_CASES: Array<MasterAdminTwoFactorCase> = [];

for (const isRequiredOfMasterAdmins of [false, true]) {
  for (const isSsoRequired of [false, true]) {
    for (const isMasterAdmin of [false, true]) {
      for (const isPasswordGenerated of [false, true]) {
        for (const ownTwoFactor of [
          OwnTwoFactor.OffWithNothingSetUp,
          OwnTwoFactor.OffWithAnAppSetUp,
          OwnTwoFactor.OnWithASecondStep,
          OwnTwoFactor.OnWithNothingSetUp,
        ]) {
          const isRequiredOfThisAccount: boolean =
            isRequiredOfMasterAdmins && isMasterAdmin && !isPasswordGenerated;

          let expected: Outcome;

          if (isSsoRequired && !isMasterAdmin) {
            expected = Outcome.RefusedForSso;
          } else if (ownTwoFactor === OwnTwoFactor.OnWithASecondStep) {
            expected = Outcome.AskedForTheSecondStep;
          } else if (ownTwoFactor === OwnTwoFactor.OnWithNothingSetUp) {
            expected = Outcome.WalkedThroughEnrolment;
          } else if (!isRequiredOfThisAccount) {
            expected = Outcome.SignedIn;
          } else if (ownTwoFactor === OwnTwoFactor.OffWithAnAppSetUp) {
            expected = Outcome.AskedForTheSecondStep;
          } else {
            expected = Outcome.WalkedThroughEnrolment;
          }

          MASTER_ADMIN_TWO_FACTOR_CASES.push({
            isRequiredOfMasterAdmins,
            isSsoRequired,
            isMasterAdmin,
            isPasswordGenerated,
            ownTwoFactor,
            expected,
          });
        }
      }
    }
  }
}

describe("two-factor authentication required of every master admin (#13125)", () => {
  async function signInWithPassword(): Promise<Answer> {
    sendErrorResponse.mockClear();
    sendEntityResponse.mockClear();

    return await invoke("/login", {
      data: {
        email: USER_EMAIL,
        password: { _type: "HashedString", value: PASSWORD },
      },
    });
  }

  it.each(MASTER_ADMIN_TWO_FACTOR_CASES)(
    "required of master admins: $isRequiredOfMasterAdmins, SSO required: $isSsoRequired, master admin: $isMasterAdmin, password generated: $isPasswordGenerated, own two-factor authentication $ownTwoFactor -> $expected",
    async (testCase: MasterAdminTwoFactorCase) => {
      getRequireSsoForLogin.mockResolvedValue(testCase.isSsoRequired);
      getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(
        testCase.isRequiredOfMasterAdmins,
      );
      storeAccountOf(testCase);

      const answer: Answer = await signInWithPassword();

      expect(outcome(answer)).toBe(testCase.expected);
      expectSessionIf(testCase.expected === Outcome.SignedIn);

      /*
       * Read only for a master admin it would cover whose own two-factor
       * authentication is off: nobody else's sign-in depends on it.
       */
      expect(getRequireTwoFactorAuthForMasterAdmins.mock.calls.length).toBe(
        testCase.isMasterAdmin &&
          !testCase.isPasswordGenerated &&
          isOwnTwoFactorOff(testCase.ownTwoFactor)
          ? 1
          : 0,
      );
    },
  );

  it("walks a master admin with nothing set up through the enrolment Require Two Factor Auth's is: a QR code, and nothing that signs in", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(true);
    storeAccountOf({
      isMasterAdmin: true,
      isPasswordGenerated: false,
      ownTwoFactor: OwnTwoFactor.OffWithNothingSetUp,
    });

    await signInWithPassword();

    const miscData: JSONObject = (
      sendEntityResponse.mock.calls[0]![4] as JSONObject
    )["miscData"] as JSONObject;

    expect(miscData["twoFactorEnrolmentRequired"]).toBe(true);
    expect(miscData["twoFactorAuthId"]).toBe(PENDING_ENROLMENT_ID);
    expect(String(miscData["twoFactorOtpUrl"])).toMatch(/^otpauth:\/\/totp\//);
    expect(miscData["accessToken"]).toBeUndefined();
    expectSessionIf(false);
    // A master admin's enrolment asks no project whether SSO manages it.
    expect(teamMemberFindBy).not.toHaveBeenCalled();
  });

  it("is read at every sign-in: turned off, the next one asks for nothing; turned on again, it asks again", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    storeAccountOf({
      isMasterAdmin: true,
      isPasswordGenerated: false,
      ownTwoFactor: OwnTwoFactor.OffWithAnAppSetUp,
    });

    getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(true);
    expect(outcome(await signInWithPassword())).toBe(
      Outcome.AskedForTheSecondStep,
    );

    getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(false);
    expect(outcome(await signInWithPassword())).toBe(Outcome.SignedIn);

    getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(true);
    expect(outcome(await signInWithPassword())).toBe(
      Outcome.AskedForTheSecondStep,
    );
  });

  it("covers someone made a master admin after it was turned on, from their next sign-in", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(true);
    storeAccountOf({
      isMasterAdmin: false,
      isPasswordGenerated: false,
      ownTwoFactor: OwnTwoFactor.OffWithNothingSetUp,
    });

    expect(outcome(await signInWithPassword())).toBe(Outcome.SignedIn);

    storedRow["isMasterAdmin"] = true;

    expect(outcome(await signInWithPassword())).toBe(
      Outcome.WalkedThroughEnrolment,
    );
  });

  it("a switch that cannot be read refuses a master admin's sign-in, and hands out nothing", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    getRequireTwoFactorAuthForMasterAdmins.mockRejectedValue(
      new Error("connection refused"),
    );
    storeAccountOf({
      isMasterAdmin: true,
      isPasswordGenerated: false,
      ownTwoFactor: OwnTwoFactor.OffWithNothingSetUp,
    });

    const answer: Answer = await signInWithPassword();

    expect(outcome(answer)).toBe("refused: connection refused");
    expectSessionIf(false);
    expect(totpCreate).not.toHaveBeenCalled();
  });

  it("a switch that cannot be read changes nobody else's sign-in: it is not read", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    getRequireTwoFactorAuthForMasterAdmins.mockRejectedValue(
      new Error("connection refused"),
    );
    storeAccountOf({
      isMasterAdmin: false,
      isPasswordGenerated: false,
      ownTwoFactor: OwnTwoFactor.OffWithNothingSetUp,
    });

    expect(outcome(await signInWithPassword())).toBe(Outcome.SignedIn);
    expect(getRequireTwoFactorAuthForMasterAdmins).not.toHaveBeenCalled();
  });

  it("a passkey signs a master admin in with no second step after it, and reads no switch", async () => {
    getRequireSsoForLogin.mockResolvedValue(false);
    getRequireTwoFactorAuthForMasterAdmins.mockResolvedValue(true);
    storeAccountOf({
      isMasterAdmin: true,
      isPasswordGenerated: false,
      ownTwoFactor: OwnTwoFactor.OffWithNothingSetUp,
    });

    const answer: Answer = await invoke(
      "/passkey-login",
      { credential: { id: "credential" } },
      { [PASSKEY_COOKIE]: CHALLENGE_ID },
    );

    expect(outcome(answer)).toBe(Outcome.SignedIn);
    expectSessionIf(true);
    expect(getRequireTwoFactorAuthForMasterAdmins).not.toHaveBeenCalled();
    expect(totpFindBy).not.toHaveBeenCalled();
  });
});
