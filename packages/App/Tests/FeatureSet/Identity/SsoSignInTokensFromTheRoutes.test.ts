import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import SSORouter from "../../../FeatureSet/Identity/API/SSO";
import GlobalSSORouter from "../../../FeatureSet/Identity/API/GlobalSSO";
import OIDCRouter from "../../../FeatureSet/Identity/API/OIDC";
import GlobalOIDCRouter from "../../../FeatureSet/Identity/API/GlobalOIDC";
import {
  SamlKeyPair,
  buildSamlResponse,
  generateRsaKeyPair,
  minutesAfter,
  signElement,
  toBase64,
} from "./SamlTestKit";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import MasterAdminTwoFactorRequirement from "Common/Server/Utils/MasterAdminTwoFactorRequirement";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import CookieUtil from "Common/Server/Utils/Cookie";
import {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  RequestHandler,
} from "Common/Server/Utils/Express";
import JSONWebToken, { PURPOSE_CLAIM } from "Common/Server/Utils/JsonWebToken";
import User from "Common/Models/DatabaseModels/User";
import Dictionary from "Common/Types/Dictionary";
import Email from "Common/Types/Email";
import { JSONObject } from "Common/Types/JSON";
import JsonWebTokenPurpose from "Common/Types/JsonWebTokenPurpose";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import SsoProviderType from "Common/Types/SSO/SsoProviderType";
import { MobileSsoSignIn } from "Common/Types/SSO/MobileSsoHandOff";
import BadDataException from "Common/Types/Exception/BadDataException";
import MobileSsoHandOffService, {
  MobileSsoHandOffRequest,
} from "Common/Server/Services/MobileSsoHandOffService";
import FakeMobileSsoHandOffRedis from "Common/Tests/Server/TestingUtils/Redis/FakeMobileSsoHandOffRedis";
import { getMobileSsoRelayState } from "../../../FeatureSet/Identity/Utils/MobileSso";
import { setTestBillingEnabled } from "Common/Tests/Server/Enterprise/TestBillingFlag";

/*
 * ---------------------------------------------------------------------------
 * WHAT AN SSO SIGN-IN HANDS OUT: A SESSION, AND AN SSO SIGN-IN THAT IS NONE.
 *
 * A sign-in through a project's SAML or OIDC provider, or through one of the
 * server's Global SAML and OIDC providers, hands out two tokens - to a
 * browser as cookies, to the mobile app on its deep link:
 *
 *   - a session: the access token of the UserSession the sign-in made,
 *     which the API takes as the person for fifteen minutes and the
 *     session's refresh token renews;
 *   - an SSO sign-in: thirty days of proof that the person signed in
 *     through that provider, which a project that requires SSO reads next
 *     to the person's session - and which is no session at all.
 *
 * Each sign-in here runs through its real route handler, and the real
 * CookieUtil and JSONWebToken mint the tokens. A SAML response is signed at
 * run time by a generated identity provider key and checked by the real
 * SSOUtil; an OIDC sign-in comes back with the state cookie its start set,
 * signed for real, and the code exchange answers with the identity (the
 * exchange itself is OIDC.test.ts's subject). Only the database, the cache
 * and the response writers are stand-ins. What the route handed out is then
 * read the way the API reads a request (UserMiddleware).
 * ---------------------------------------------------------------------------
 */

const HOST: string = "oneuptime.example.com";
const SERVER: string = `https://${HOST}`;

const ISSUER: string = "https://idp.example.com/realms/acme";
const USER_EMAIL: string = "fox.mulder@example.com";
const USER_ID: string = "1abc0000-0000-4000-8000-0000000000f1";
const TEAM_ID: string = "1abc0000-0000-4000-8000-0000000000f2";
const SESSION_ID: string = "1abc0000-0000-4000-8000-0000000000f3";

const PROJECT_ID: string = "2bcd0000-0000-4000-8000-0000000000a1";
const PROJECT_SSO_ID: string = "2bcd0000-0000-4000-8000-0000000000b2";
const PROJECT_OIDC_ID: string = "2bcd0000-0000-4000-8000-0000000000c3";
const GLOBAL_SSO_ID: string = "4fab0000-0000-4000-8000-0000000000e1";
const GLOBAL_OIDC_ID: string = "4fab0000-0000-4000-8000-0000000000f2";

/*
 * The teams a sign-in adds people to are read as the project's own
 * (SsoTeamMembership.getProjectTeams, #11149): every team a provider names
 * here is one (./SsoProjectTeamsStandIn).
 */
jest.mock("Common/Server/Services/TeamService", () => {
  return (
    jest.requireActual(
      "./SsoProjectTeamsStandIn",
    ) as typeof import("./SsoProjectTeamsStandIn")
  ).everyTeamInItsProject();
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("Common/Tests/Server/Enterprise/TestBillingFlag") =
    jest.requireActual(
      "Common/Tests/Server/Enterprise/TestBillingFlag",
    ) as typeof import("Common/Tests/Server/Enterprise/TestBillingFlag");

  const environment: Record<string, unknown> = billingFlag.withLiveBillingFlag(
    jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );

  environment["Host"] = "oneuptime.example.com";
  environment["HttpProtocol"] = "https://";

  return environment;
});

// Where the mobile app's SSO hand-off is kept (#9989): its scripts, in memory.
const mockHandOffRedis: FakeMobileSsoHandOffRedis =
  new FakeMobileSsoHandOffRedis();

jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): unknown => {
        return mockHandOffRedis;
      },
      isConnected: (): boolean => {
        return true;
      },
    },
  };
});

// The cache that remembers which responses were used: SET NX, in memory.
const cacheEntries: Set<string> = new Set();

jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: {
      setStringIfNotExists: (namespace: string, key: string): unknown => {
        const fullKey: string = `${namespace}-${key}`;

        if (cacheEntries.has(fullKey)) {
          return Promise.resolve(false);
        }

        cacheEntries.add(fullKey);
        return Promise.resolve(true);
      },
    },
  };
});

const userFindOneBy: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/UserService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: (...args: Array<unknown>): unknown => {
        return userFindOneBy(...args);
      },
      createByEmail: jest.fn(),
      // Nobody here is blocked.
      isUserBlocked: (): Promise<boolean> => {
        return Promise.resolve(false);
      },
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
      /*
       * The sessions these sign-ins make are live, as the API reads each
       * request's (readRequestSession); what an ended one does is
       * Common's EndedSessionAccessToken.test.ts.
       */
      isSessionLive: (): Promise<boolean> => {
        return Promise.resolve(true);
      },
    },
  };
});

jest.mock("Common/Server/Services/TeamMemberService", () => {
  return {
    __esModule: true,
    default: {
      // Already a member of the project: nobody joins a team here.
      countBy: (): Promise<PositiveNumber> => {
        return Promise.resolve(new PositiveNumber(1));
      },
      create: jest.fn(),
      findBy: jest.fn(),
      // Signing in accepts an invitation into the project still pending (#9819).
      updateBy: (): Promise<number> => {
        return Promise.resolve(0);
      },
    },
  };
});

jest.mock("Common/Server/Services/AccessTokenService", () => {
  return {
    __esModule: true,
    default: {
      refreshUserAllPermissions: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/UserProjectSsoConsentService", () => {
  return {
    __esModule: true,
    default: {
      hasConsent: (): Promise<boolean> => {
        return Promise.resolve(true);
      },
      recordConsent: jest.fn(),
    },
  };
});

const projectSsoFindOneBy: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/ProjectSsoService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: (...args: Array<unknown>): unknown => {
        return projectSsoFindOneBy(...args);
      },
    },
  };
});

const globalSsoFindOneBy: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/GlobalSsoService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: (...args: Array<unknown>): unknown => {
        return globalSsoFindOneBy(...args);
      },
      findBy: jest.fn(),
    },
  };
});

const projectOidcFindOneBy: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/ProjectOidcService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: (...args: Array<unknown>): unknown => {
        return projectOidcFindOneBy(...args);
      },
    },
  };
});

const globalOidcFindOneBy: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/GlobalOidcService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: (...args: Array<unknown>): unknown => {
        return globalOidcFindOneBy(...args);
      },
      findBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/GlobalOidcProjectService", () => {
  return {
    __esModule: true,
    default: {
      findBy: (): Promise<unknown> => {
        return Promise.resolve([
          {
            projectId: new (
              jest.requireActual("Common/Types/ObjectID") as {
                default: typeof ObjectID;
              }
            ).default("2bcd0000-0000-4000-8000-0000000000a1"),
            teams: [],
          },
        ]);
      },
    },
  };
});

/*
 * The provider's discovery document, as the client was made from it: where
 * it ends its sessions, or nothing (Google's names none).
 */
const discovery: { endSessionEndpoint: string | null } = {
  endSessionEndpoint: null,
};

const OIDC_ID_TOKEN: string =
  "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJmb3gubXVsZGVyIn0.c2lnbmF0dXJl";

// The provider answered the code with an ID token that validated, for this person.
jest.mock("../../../FeatureSet/Identity/Utils/OIDC", () => {
  return {
    __esModule: true,
    default: {
      createClient: (): Promise<unknown> => {
        return Promise.resolve({});
      },
      exchangeCodeAndValidate: (): Promise<unknown> => {
        const identity: typeof import("Common/Types/Email") =
          jest.requireActual("Common/Types/Email");

        return Promise.resolve({
          email: new identity.default("fox.mulder@example.com"),
          name: null,
          idToken:
            "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJmb3gubXVsZGVyIn0.c2lnbmF0dXJl",
        });
      },
      getEndSessionEndpoint: (): string | null => {
        return discovery.endSessionEndpoint;
      },
      // What a sign-in's start asks for (#9989's start-route tests).
      generateState: (): string => {
        return "state";
      },
      generateNonce: (): string => {
        return "nonce";
      },
      generateCodeVerifier: (): string => {
        return "code-verifier";
      },
      generateCodeChallenge: (): string => {
        return "code-challenge";
      },
      generateAuthorizationUrl: (): string => {
        return "https://idp.example.com/authorize";
      },
    },
  };
});

jest.mock("Common/Server/Services/GlobalSsoProjectService", () => {
  return {
    __esModule: true,
    default: {
      findBy: (): Promise<unknown> => {
        return Promise.resolve([
          {
            projectId: new (
              jest.requireActual("Common/Types/ObjectID") as {
                default: typeof ObjectID;
              }
            ).default("2bcd0000-0000-4000-8000-0000000000a1"),
            teams: [],
          },
        ]);
      },
    },
  };
});

jest.mock("../../../FeatureSet/Identity/Utils/AuthenticationEmail", () => {
  return {
    __esModule: true,
    default: { sendVerificationEmail: jest.fn() },
  };
});

jest.mock("Common/Server/DatabaseConfig", () => {
  return {
    __esModule: true,
    default: {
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

const render: jest.Mock = jest.fn();
const sendErrorResponse: jest.Mock = jest.fn();
const responseRedirect: jest.Mock = jest.fn();

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      render: (...args: Array<unknown>): unknown => {
        return render(...args);
      },
      sendErrorResponse: (...args: Array<unknown>): unknown => {
        return sendErrorResponse(...args);
      },
      redirect: (...args: Array<unknown>): unknown => {
        return responseRedirect(...args);
      },
      setNoCacheHeaders: jest.fn(),
    },
  };
});

// Express 4 keeps these on each stack layer; its typings leave them out.
interface RouteLayer {
  route?:
    | {
        path: string;
        methods: Record<string, boolean>;
        stack: Array<{ handle: RequestHandler }>;
      }
    | undefined;
}

function handlerFor(
  router: ExpressRouter,
  method: "get" | "post",
  path: string,
): RequestHandler {
  const layers: Array<RouteLayer> = (
    router as unknown as { stack: Array<RouteLayer> }
  ).stack;

  const layer: RouteLayer | undefined = layers.find((candidate: RouteLayer) => {
    return (
      candidate.route?.path === path && Boolean(candidate.route.methods[method])
    );
  });

  if (!layer?.route) {
    throw new Error(`${method.toUpperCase()} ${path} is not registered`);
  }

  return layer.route.stack[layer.route.stack.length - 1]!.handle;
}

/*
 * "mobile app" is an app from before #9989, which names no hand-off and is
 * handed the session on its deep link; "mobile app with a hand-off" starts
 * with a state and a PKCE challenge and is handed a one-time code.
 */
type SignInFrom = "browser" | "mobile app" | "mobile app with a hand-off";

// What the provider sends the browser back to the route with.
interface ProviderAnswer {
  body: JSONObject;
  query: JSONObject;
  cookies: Dictionary<string>;
}

interface Flow {
  name: string;
  router: ExpressRouter;
  method: "get" | "post";
  path: string;
  // The route that starts the sign-in, and the cookie OIDC keeps its state in.
  startPath: string;
  stateCookieName: string | null;
  params: Record<string, string>;
  providerId: string;
  providerType: SsoProviderType;
  // `mobileFlowId`: the hand-off the sign-in's start kept, if any.
  answer: (from: SignInFrom, mobileFlowId: string | null) => ProviderAnswer;
  // The cookie the SSO sign-in is set in, and the deep link parameter it rides in.
  ssoCookieName: string;
  deepLinkParameter: string;
}

/*
 * A SAML provider posts a signed response to the Reply URL, with the
 * RelayState the start gave it: "mobile", or "mobile:<flow id>".
 */
function samlAnswer(data: {
  entityId: string;
  replyUrl: string;
  providerId: string;
}): (from: SignInFrom, mobileFlowId: string | null) => ProviderAnswer {
  return (from: SignInFrom, mobileFlowId: string | null): ProviderAnswer => {
    return {
      body: {
        SAMLResponse: signedResponse(data),
        ...(from === "browser"
          ? {}
          : { RelayState: getMobileSsoRelayState(mobileFlowId) }),
      },
      query: {},
      /*
       * The browser that started a sign-in with a hand-off posts the answer
       * with the intent cookie its start set (SameSite=None on HTTPS).
       */
      cookies: mobileFlowId
        ? { [`sso-mobile-intent-${data.providerId}`]: mobileFlowId }
        : {},
    };
  };
}

/*
 * An OIDC provider sends the browser back with a code and the state, to
 * the route that reads the state cookie the sign-in's start set: signed for
 * real, saying whether the mobile app started it, and with which hand-off.
 */
function oidcAnswer(
  stateCookieName: string,
): (from: SignInFrom, mobileFlowId: string | null) => ProviderAnswer {
  return (from: SignInFrom, mobileFlowId: string | null): ProviderAnswer => {
    return {
      body: {},
      query: { code: "authorization-code", state: "state" },
      cookies: {
        [stateCookieName]: JSONWebToken.signJsonPayload(
          {
            state: "state",
            nonce: "nonce",
            codeVerifier: "code-verifier",
            isMobile: from !== "browser",
            ...(mobileFlowId ? { mobileFlowId } : {}),
          },
          10 * 60,
        ),
      },
    };
  };
}

// The app's PKCE verifier (RFC 7636, appendix B), its challenge and state.
const APP_CODE_VERIFIER: string = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const APP_HAND_OFF: MobileSsoHandOffRequest = {
  codeChallenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
  codeChallengeMethod: "S256",
  state: "the-apps-own-state-" + "0123456789".repeat(4),
};

const FLOWS: Array<Flow> = [
  {
    name: "a project SAML sign-in",
    router: SSORouter,
    method: "post",
    path: "/idp-login/:projectId/:projectSsoId",
    startPath: "/sso/:projectId/:projectSsoId",
    stateCookieName: null,
    params: { projectId: PROJECT_ID, projectSsoId: PROJECT_SSO_ID },
    providerId: PROJECT_SSO_ID,
    providerType: SsoProviderType.ProjectSSO,
    answer: samlAnswer({
      entityId: `${SERVER}/${PROJECT_ID}/${PROJECT_SSO_ID}`,
      replyUrl: `${SERVER}/identity/idp-login/${PROJECT_ID}/${PROJECT_SSO_ID}`,
      providerId: PROJECT_SSO_ID,
    }),
    ssoCookieName: CookieUtil.getUserSSOKey(new ObjectID(PROJECT_ID)),
    deepLinkParameter: "ssoToken",
  },
  {
    name: "a project OIDC sign-in",
    router: OIDCRouter,
    method: "get",
    path: "/oidc-callback/:projectId/:projectOidcId",
    startPath: "/oidc/:projectId/:projectOidcId",
    stateCookieName: `oidc-state-${PROJECT_OIDC_ID}`,
    params: { projectId: PROJECT_ID, projectOidcId: PROJECT_OIDC_ID },
    providerId: PROJECT_OIDC_ID,
    providerType: SsoProviderType.ProjectOIDC,
    answer: oidcAnswer(`oidc-state-${PROJECT_OIDC_ID}`),
    ssoCookieName: CookieUtil.getUserSSOKey(new ObjectID(PROJECT_ID)),
    deepLinkParameter: "ssoToken",
  },
  {
    name: "a Global SAML sign-in",
    router: GlobalSSORouter,
    method: "post",
    path: "/global-idp-login/:globalSsoId",
    startPath: "/global-sso/:globalSsoId",
    stateCookieName: null,
    params: { globalSsoId: GLOBAL_SSO_ID },
    providerId: GLOBAL_SSO_ID,
    providerType: SsoProviderType.GlobalSSO,
    answer: samlAnswer({
      entityId: `${SERVER}/global-sso/${GLOBAL_SSO_ID}`,
      replyUrl: `${SERVER}/identity/global-idp-login/${GLOBAL_SSO_ID}`,
      providerId: GLOBAL_SSO_ID,
    }),
    ssoCookieName: CookieUtil.getGlobalSSOKey(),
    deepLinkParameter: "globalSsoToken",
  },
  {
    name: "a Global OIDC sign-in",
    router: GlobalOIDCRouter,
    method: "get",
    path: "/global-oidc-callback/:globalOidcId",
    startPath: "/global-oidc/:globalOidcId",
    stateCookieName: `global-oidc-state-${GLOBAL_OIDC_ID}`,
    params: { globalOidcId: GLOBAL_OIDC_ID },
    providerId: GLOBAL_OIDC_ID,
    providerType: SsoProviderType.GlobalOIDC,
    answer: oidcAnswer(`global-oidc-state-${GLOBAL_OIDC_ID}`),
    ssoCookieName: CookieUtil.getGlobalSSOKey(),
    deepLinkParameter: "globalSsoToken",
  },
];

let idpKeys: SamlKeyPair;
let responseCounter: number = 0;

// The person's session at the identity provider, as its assertions name it.
const SAML_SESSION_INDEX: string =
  "_be9967abd904ddcae3c0eb4189adbe3f71e327cf93";

/*
 * What the identity provider's assertions carry besides who signed in: a
 * SessionIndex, and the Name ID's attributes when a test sets them.
 */
const samlExtras: {
  sessionIndex: string | null;
  rawNameIdAttributes?: string | undefined;
} = { sessionIndex: SAML_SESSION_INDEX };

beforeAll(() => {
  idpKeys = generateRsaKeyPair();
});

function signedResponse(data: { entityId: string; replyUrl: string }): string {
  responseCounter++;

  return toBase64(
    signElement(
      buildSamlResponse({
        issuer: ISSUER,
        email: USER_EMAIL,
        issuedAt: minutesAfter(new Date(), 0),
        responseId: `_response_${responseCounter}`,
        assertionId: `_assertion_${responseCounter}`,
        audienceRestrictions: [[data.entityId]],
        recipient: data.replyUrl,
        destination: data.replyUrl,
        inResponseTo: "_request_1",
        sessionIndex: samlExtras.sessionIndex,
        rawNameIdAttributes: samlExtras.rawNameIdAttributes,
      }),
      "Assertion",
      idpKeys.privateKey,
    ),
  );
}

interface SignIn {
  cookies: Dictionary<string>;
  deepLink: URLSearchParams | null;
}

// What a start route did: sent the browser to the provider, or to the app.
interface Start {
  redirectedTo: string;
  // Set when the start ended on the app's deep link instead.
  deepLink: URLSearchParams | null;
  cookies: Dictionary<string>;
}

// Starts a sign-in through the flow's start route, with `query`.
async function startFrom(flow: Flow, query: JSONObject): Promise<Start> {
  const cookies: Dictionary<string> = {};
  const resRedirect: jest.Mock = jest.fn();

  const req: ExpressRequest = {
    params: flow.params,
    body: {},
    query: query,
    headers: {},
    cookies: {},
    socket: { remoteAddress: "127.0.0.1" },
    get: (): undefined => {
      return undefined;
    },
  } as unknown as ExpressRequest;

  const res: ExpressResponse = {
    redirect: resRedirect,
    status: jest.fn(() => {
      return res;
    }),
    send: jest.fn().mockReturnThis(),
    json: jest.fn().mockReturnThis(),
    cookie: jest.fn((name: string, value: string) => {
      cookies[name] = value;
      return res;
    }),
    clearCookie: jest.fn().mockReturnThis(),
  } as unknown as ExpressResponse;

  responseRedirect.mockClear();

  let nextError: unknown = undefined;

  await (handlerFor(flow.router, "get", flow.startPath)(
    req,
    res,
    (err?: unknown): void => {
      nextError = err;
    },
  ) as unknown as Promise<void>);

  expect(nextError).toBeUndefined();
  expect(sendErrorResponse).not.toHaveBeenCalled();

  if (resRedirect.mock.calls.length > 0) {
    expect(responseRedirect).not.toHaveBeenCalled();

    const link: string = resRedirect.mock.calls[0]![0] as string;

    expect(link.startsWith("oneuptime://sso-callback?")).toBe(true);

    return {
      redirectedTo: link,
      deepLink: new URLSearchParams(link.split("?")[1] || ""),
      cookies,
    };
  }

  expect(responseRedirect).toHaveBeenCalledTimes(1);

  return {
    redirectedTo: String(responseRedirect.mock.calls[0]![2]),
    deepLink: null,
    cookies,
  };
}

/*
 * The hand-off flow a start carries through the provider's round trip:
 * SAML's RelayState ("mobile:<flow id>"), OIDC's signed state cookie.
 */
function carriedFlowId(flow: Flow, start: Start): string | null {
  if (flow.stateCookieName) {
    const decoded: Record<string, unknown> = JSONWebToken.decodeJsonPayload(
      start.cookies[flow.stateCookieName]!,
    ) as unknown as Record<string, unknown>;

    expect(decoded["isMobile"]).toBe(true);

    return (decoded["mobileFlowId"] as string | undefined) || null;
  }

  const relayState: string | null = new globalThis.URL(
    start.redirectedTo,
  ).searchParams.get("RelayState");

  expect(relayState === "mobile" || relayState?.startsWith("mobile:")).toBe(
    true,
  );

  return relayState === "mobile" ? null : relayState!.slice("mobile:".length);
}

/*
 * Signs in through the flow's route, from a browser or from the mobile app.
 * A sign-in with a hand-off carries `startedFlowId` - the one its start
 * route kept - or one kept here, as the start would have.
 */
async function signIn(
  flow: Flow,
  from: SignInFrom,
  startedFlowId?: string,
  // The answer posted from a browser other than the one that started it.
  options: { fromAnotherBrowser?: boolean } = {},
): Promise<SignIn> {
  const cookies: Dictionary<string> = {};
  const resRedirect: jest.Mock = jest.fn();
  // The hand-off the start route keeps for an app that names one (#9989).
  const mobileFlowId: string | null =
    from === "mobile app with a hand-off"
      ? startedFlowId || (await MobileSsoHandOffService.startFlow(APP_HAND_OFF))
      : null;
  const answer: ProviderAnswer = flow.answer(from, mobileFlowId);

  if (options.fromAnotherBrowser) {
    answer.cookies = {};
  }

  const req: ExpressRequest = {
    params: flow.params,
    body: answer.body,
    query: answer.query,
    headers: {},
    cookies: answer.cookies,
    socket: { remoteAddress: "127.0.0.1" },
    get: (): undefined => {
      return undefined;
    },
  } as unknown as ExpressRequest;

  const res: ExpressResponse = {
    redirect: resRedirect,
    status: jest.fn(() => {
      return res;
    }),
    send: jest.fn().mockReturnThis(),
    json: jest.fn().mockReturnThis(),
    cookie: jest.fn((name: string, value: string) => {
      cookies[name] = value;
      return res;
    }),
    clearCookie: jest.fn().mockReturnThis(),
  } as unknown as ExpressResponse;

  let nextError: unknown = undefined;

  await (handlerFor(flow.router, flow.method, flow.path)(
    req,
    res,
    (err?: unknown): void => {
      nextError = err;
    },
  ) as unknown as Promise<void>);

  expect(nextError).toBeUndefined();
  expect(sendErrorResponse).not.toHaveBeenCalled();
  expect(createSession).toHaveBeenCalledTimes(1);

  let deepLink: URLSearchParams | null = null;

  if (from !== "browser") {
    expect(resRedirect).toHaveBeenCalledTimes(1);

    const link: string = resRedirect.mock.calls[0]![0] as string;

    expect(link.startsWith("oneuptime://sso-callback?")).toBe(true);
    deepLink = new URLSearchParams(link.split("?")[1] || "");
  }

  return { cookies, deepLink };
}

// A request that carries `token` the way the API reads a session.
function requestCarrying(
  token: string,
  carrier: "cookie" | "bearer",
  extra: { cookies?: Dictionary<string>; headers?: Dictionary<string> } = {},
): ExpressRequest {
  return {
    params: {},
    query: {},
    body: {},
    cookies: {
      ...(carrier === "cookie"
        ? { [CookieUtil.getUserTokenKey()]: token }
        : {}),
      ...(extra.cookies || {}),
    },
    headers: {
      ...(carrier === "bearer" ? { authorization: `Bearer ${token}` } : {}),
      ...(extra.headers || {}),
    },
  } as unknown as ExpressRequest;
}

async function readAsSession(token: string): Promise<Array<string>> {
  const kinds: Array<string> = [];

  for (const carrier of ["cookie", "bearer"] as const) {
    const read: RequestSession = await UserMiddleware.readRequestSession(
      requestCarrying(token, carrier),
    );

    kinds.push(read.kind);
  }

  return kinds;
}

function existingUser(): User {
  const user: User = new User();
  user.id = new ObjectID(USER_ID);
  user.email = new Email(USER_EMAIL);
  user.isMasterAdmin = false;
  user.isEmailVerified = true;
  user.isBlocked = false;
  return user;
}

beforeEach(() => {
  jest.clearAllMocks();
  cacheEntries.clear();
  mockHandOffRedis.entries.clear();
  mockHandOffRedis.evals.length = 0;
  setTestBillingEnabled(false);
  samlExtras.sessionIndex = SAML_SESSION_INDEX;
  samlExtras.rawNameIdAttributes = undefined;

  userFindOneBy.mockResolvedValue(existingUser());

  const provider: JSONObject = {
    signOnURL: "https://idp.example.com/sso",
    issuerURL: ISSUER,
    teams: [{ id: new ObjectID(TEAM_ID) }],
  };

  projectSsoFindOneBy.mockImplementation((): Promise<unknown> => {
    return Promise.resolve({
      ...provider,
      id: new ObjectID(PROJECT_SSO_ID),
      projectId: new ObjectID(PROJECT_ID),
      publicCertificate: idpKeys.publicKey,
    });
  });

  globalSsoFindOneBy.mockImplementation((): Promise<unknown> => {
    return Promise.resolve({
      ...provider,
      id: new ObjectID(GLOBAL_SSO_ID),
      publicCertificate: idpKeys.publicKey,
      disableSignUpWithSso: false,
      restrictToAttachedProjects: false,
    });
  });

  const oidcProvider: JSONObject = {
    discoveryURL: "https://idp.example.com/.well-known/openid-configuration",
    issuerURL: ISSUER,
    clientId: "oneuptime",
    clientSecret: "client-secret",
    teams: [{ id: new ObjectID(TEAM_ID) }],
  };

  projectOidcFindOneBy.mockImplementation((): Promise<unknown> => {
    return Promise.resolve({
      ...oidcProvider,
      id: new ObjectID(PROJECT_OIDC_ID),
      projectId: new ObjectID(PROJECT_ID),
    });
  });

  globalOidcFindOneBy.mockImplementation((): Promise<unknown> => {
    return Promise.resolve({
      ...oidcProvider,
      id: new ObjectID(GLOBAL_OIDC_ID),
      disableSignUpWithSso: false,
      restrictToAttachedProjects: false,
    });
  });

  createSession.mockResolvedValue({
    session: { id: new ObjectID(SESSION_ID) },
    refreshToken: "refresh-token",
    refreshTokenExpiresAt: new Date(Date.now() + 30 * 24 * 60 * 60 * 1000),
  });
});

/*
 * Every sign-in, on a self-hosted server (billing off) and on the hosted
 * service (billing on, where a project's own provider also needs the
 * account's consent - given here).
 */
const RUNS: Array<{ name: string; flow: Flow; billing: boolean }> = [
  false,
  true,
].flatMap((billing: boolean) => {
  return FLOWS.map((flow: Flow) => {
    return { name: `${flow.name}, billing=${billing}`, flow, billing };
  });
});

describe.each(RUNS)(
  "$name",
  ({ flow, billing }: { flow: Flow; billing: boolean }) => {
    beforeEach(() => {
      setTestBillingEnabled(billing);
    });

    test("from a browser, sets a session the API takes as the person", async () => {
      const { cookies } = await signIn(flow, "browser");
      const session: string | undefined = cookies[CookieUtil.getUserTokenKey()];

      expect(session).toBeDefined();
      expect(JSONWebToken.decodeJsonPayload(session!)).toEqual(
        expect.objectContaining({
          [PURPOSE_CLAIM]: JsonWebTokenPurpose.UserSession,
          userId: USER_ID,
          sessionId: SESSION_ID,
        }),
      );
      expect(await readAsSession(session!)).toEqual(["user", "user"]);
    });

    test("from a browser, sets an SSO sign-in that is no session, sent as the access-token cookie or a bearer token", async () => {
      const { cookies } = await signIn(flow, "browser");
      const ssoSignIn: string | undefined = cookies[flow.ssoCookieName];

      expect(ssoSignIn).toBeDefined();
      expect(JSONWebToken.decodeJsonPayload(ssoSignIn!)).toEqual(
        expect.objectContaining({
          [PURPOSE_CLAIM]: JsonWebTokenPurpose.SsoSignIn,
          userId: USER_ID,
          ssoProviderId: flow.providerId,
          ssoProviderType: flow.providerType,
        }),
      );
      expect(await readAsSession(ssoSignIn!)).toEqual(["invalid", "invalid"]);
    });

    test("from a browser, the SSO sign-in is read as one next to the person's session, in its own cookie", async () => {
      const { cookies } = await signIn(flow, "browser");

      const req: ExpressRequest = requestCarrying(
        cookies[CookieUtil.getUserTokenKey()]!,
        "cookie",
        { cookies: { [flow.ssoCookieName]: cookies[flow.ssoCookieName]! } },
      );

      expect(
        UserMiddleware.doesSsoTokenForProjectExist(
          req,
          new ObjectID(PROJECT_ID),
          new ObjectID(USER_ID),
          new ObjectID(flow.providerId),
        ),
      ).toBe(true);
    });

    test("from the mobile app, hands it a session on its deep link that the API takes as the person", async () => {
      const { deepLink } = await signIn(flow, "mobile app");
      const accessToken: string | null = deepLink!.get("accessToken");

      expect(accessToken).not.toBeNull();
      expect(JSONWebToken.decodeJsonPayload(accessToken!)[PURPOSE_CLAIM]).toBe(
        JsonWebTokenPurpose.UserSession,
      );
      expect(await readAsSession(accessToken!)).toEqual(["user", "user"]);
    });

    test("from the mobile app, hands it an SSO sign-in that is no session, and that its header carries as one", async () => {
      const { deepLink } = await signIn(flow, "mobile app");
      const ssoSignIn: string | null = deepLink!.get(flow.deepLinkParameter);
      const accessToken: string = deepLink!.get("accessToken")!;

      expect(ssoSignIn).not.toBeNull();
      expect(JSONWebToken.decodeJsonPayload(ssoSignIn!)[PURPOSE_CLAIM]).toBe(
        JsonWebTokenPurpose.SsoSignIn,
      );
      expect(await readAsSession(ssoSignIn!)).toEqual(["invalid", "invalid"]);

      // The headers the mobile app sends it in (api/client.ts).
      const header: Dictionary<string> =
        flow.providerType === SsoProviderType.GlobalSSO ||
        flow.providerType === SsoProviderType.GlobalOIDC
          ? { "x-global-sso-token": ssoSignIn! }
          : { "x-sso-tokens": JSON.stringify({ [PROJECT_ID]: ssoSignIn! }) };

      expect(
        UserMiddleware.doesSsoTokenForProjectExist(
          requestCarrying(accessToken, "bearer", { headers: header }),
          new ObjectID(PROJECT_ID),
          new ObjectID(USER_ID),
          new ObjectID(flow.providerId),
        ),
      ).toBe(true);
    });

    /*
     * #9989: an app that starts with a state and a PKCE challenge is handed
     * a one-time code and its state - nothing that is a session, nothing
     * about the person - and redeems it with its verifier.
     */
    test("from the mobile app with a hand-off, hands it only a one-time code and its own state", async () => {
      const { deepLink } = await signIn(flow, "mobile app with a hand-off");

      expect([...deepLink!.keys()].sort()).toEqual(["code", "state"]);
      expect(deepLink!.get("state")).toBe(APP_HAND_OFF.state);
      expect(MobileSsoHandOffService.isFlowId(deepLink!.get("code"))).toBe(
        true,
      );
    });

    test("from the mobile app with a hand-off, redeems with the verifier a session the API takes as the person, and the SSO sign-in", async () => {
      const { deepLink } = await signIn(flow, "mobile app with a hand-off");

      const signedIn: MobileSsoSignIn =
        await MobileSsoHandOffService.exchangeAuthorizationCode({
          code: deepLink!.get("code"),
          codeVerifier: APP_CODE_VERIFIER,
          state: APP_HAND_OFF.state,
        });

      expect(
        JSONWebToken.decodeJsonPayload(signedIn.accessToken)[PURPOSE_CLAIM],
      ).toBe(JsonWebTokenPurpose.UserSession);
      expect(await readAsSession(signedIn.accessToken)).toEqual([
        "user",
        "user",
      ]);
      expect(signedIn.refreshToken).toBe("refresh-token");
      expect(signedIn.userId).toBe(USER_ID);
      expect(signedIn.email).toBe(USER_EMAIL);

      const isGlobal: boolean =
        flow.providerType === SsoProviderType.GlobalSSO ||
        flow.providerType === SsoProviderType.GlobalOIDC;
      const ssoSignIn: string | undefined = isGlobal
        ? signedIn.globalSsoToken
        : signedIn.ssoToken;

      expect(ssoSignIn).toBeDefined();
      expect(signedIn.projectId).toBe(isGlobal ? undefined : PROJECT_ID);
      expect(JSONWebToken.decodeJsonPayload(ssoSignIn!)[PURPOSE_CLAIM]).toBe(
        JsonWebTokenPurpose.SsoSignIn,
      );
      expect(
        UserMiddleware.doesSsoTokenForProjectExist(
          requestCarrying(signedIn.accessToken, "bearer", {
            headers: isGlobal
              ? { "x-global-sso-token": ssoSignIn! }
              : {
                  "x-sso-tokens": JSON.stringify({ [PROJECT_ID]: ssoSignIn! }),
                },
          }),
          new ObjectID(PROJECT_ID),
          new ObjectID(USER_ID),
          new ObjectID(flow.providerId),
        ),
      ).toBe(true);
    });

    test("a start from the mobile app with a hand-off keeps the app's state and challenge for the round trip, and nothing that signs anybody in", async () => {
      const start: Start = await startFrom(flow, {
        mobile: "true",
        ...APP_HAND_OFF,
      });

      expect(start.deepLink).toBeNull();

      const flowId: string | null = carriedFlowId(flow, start);

      expect(MobileSsoHandOffService.isFlowId(flowId)).toBe(true);
      expect(mockHandOffRedis.keysStartingWith("mobile-sso-")).toEqual([
        `mobile-sso-flow-${MobileSsoHandOffService.hash(flowId!)}`,
      ]);
      expect(
        JSON.parse(
          [...mockHandOffRedis.entries.values()][0]!.value,
        ) as JSONObject,
      ).toEqual(APP_HAND_OFF);

      // SAML's fallback for a provider that drops RelayState; OIDC's signed cookie needs none.
      const intentCookie: string | undefined =
        start.cookies[`sso-mobile-intent-${flow.providerId}`];

      expect(intentCookie).toBe(
        flow.providerType === SsoProviderType.ProjectOIDC ? undefined : flowId,
      );
    });

    test("a start from the mobile app with a hand-off ends, through the provider, on a code the app redeems", async () => {
      const start: Start = await startFrom(flow, {
        mobile: "true",
        ...APP_HAND_OFF,
      });
      const { deepLink } = await signIn(
        flow,
        "mobile app with a hand-off",
        carriedFlowId(flow, start)!,
      );

      expect([...deepLink!.keys()].sort()).toEqual(["code", "state"]);

      const signedIn: MobileSsoSignIn =
        await MobileSsoHandOffService.exchangeAuthorizationCode({
          code: deepLink!.get("code"),
          codeVerifier: APP_CODE_VERIFIER,
          state: APP_HAND_OFF.state,
        });

      expect(await readAsSession(signedIn.accessToken)).toEqual([
        "user",
        "user",
      ]);

      // The flow is spent: the sign-in cannot be handed back twice.
      expect(mockHandOffRedis.keysStartingWith("mobile-sso-flow-")).toEqual([]);
    });

    test("a start with a hand-off that is not well formed ends on the app's deep link with why, and keeps nothing", async () => {
      const start: Start = await startFrom(flow, {
        mobile: "true",
        state: APP_HAND_OFF.state,
        codeChallenge: APP_HAND_OFF.codeChallenge,
        codeChallengeMethod: "plain",
      });

      expect(start.deepLink!.get("error")).toBe("sso_mobile_sign_in_failed");
      expect(start.deepLink!.get("accessToken")).toBeNull();
      expect(mockHandOffRedis.entries.size).toBe(0);
    });

    test("a start from an app from before the hand-off names none, and keeps none, as before", async () => {
      const start: Start = await startFrom(flow, { mobile: "true" });

      expect(start.deepLink).toBeNull();
      expect(carriedFlowId(flow, start)).toBeNull();
      expect(mockHandOffRedis.entries.size).toBe(0);
    });

    /*
     * A flow id copied off the address the browser was sent to the provider
     * with: someone's own sign-in, posted into it from their browser, is
     * handed nobody - not a code for their account to the app that started
     * the flow. OIDC's flow is in its signed state cookie, which only the
     * browser that started the sign-in holds.
     */
    test("from the mobile app with a hand-off, hands nothing to a SAML answer posted from another browser", async () => {
      if (flow.stateCookieName) {
        return;
      }

      const { deepLink } = await signIn(
        flow,
        "mobile app with a hand-off",
        undefined,
        { fromAnotherBrowser: true },
      );

      expect(deepLink!.get("error")).toBe("sso_mobile_sign_in_expired");
      expect(deepLink!.get("code")).toBeNull();
      expect(deepLink!.get("accessToken")).toBeNull();
      expect(mockHandOffRedis.keysStartingWith("mobile-sso-code-")).toEqual([]);
    });

    test("from the mobile app with a hand-off, gives an app that intercepted the code nothing without the verifier", async () => {
      const { deepLink } = await signIn(flow, "mobile app with a hand-off");

      await expect(
        MobileSsoHandOffService.exchangeAuthorizationCode({
          code: deepLink!.get("code"),
          codeVerifier: "an-interceptor-has-no-verifier-" + "x".repeat(20),
          state: APP_HAND_OFF.state,
        }),
      ).rejects.toThrow(BadDataException);
    });
  },
);

/*
 * ---------------------------------------------------------------------------
 * "SIGN OUT OF THE IDENTITY PROVIDER TOO" (#9535): AN OIDC SIGN-IN THROUGH A
 * PROVIDER WITH THE SWITCH ON KEEPS WHAT ITS SIGN-OUT AT THE PROVIDER NEEDS.
 *
 * The session is handed the provider, the end_session_endpoint its
 * discovery names and the sign-in's ID token, which it keeps server-side,
 * encrypted (UserSessionService.createSession). The browser gets none of it
 * - no cookie carries the ID token. The mobile app signs out of OneUptime
 * alone, so its sign-in keeps nothing; nor does a provider without the
 * switch, or one whose discovery names no end_session_endpoint.
 * ---------------------------------------------------------------------------
 */

const END_SESSION_ENDPOINT: string =
  "https://idp.example.com/realms/acme/protocol/openid-connect/logout";

const OIDC_FLOWS: Array<Flow> = FLOWS.filter((flow: Flow): boolean => {
  return (
    flow.providerType === SsoProviderType.ProjectOIDC ||
    flow.providerType === SsoProviderType.GlobalOIDC
  );
});

describe.each(OIDC_FLOWS)(
  "$name, signing people out of the provider too",
  (flow: Flow) => {
    // The provider as its row is read at the callback: with or without the switch.
    const switchIs: (on: boolean) => void = (on: boolean): void => {
      const findOneBy: jest.Mock =
        flow.providerType === SsoProviderType.GlobalOIDC
          ? globalOidcFindOneBy
          : projectOidcFindOneBy;
      const read: (() => Promise<unknown>) | undefined =
        findOneBy.getMockImplementation() as
          | (() => Promise<unknown>)
          | undefined;

      findOneBy.mockImplementation(async (): Promise<unknown> => {
        return {
          ...((await read?.()) as JSONObject),
          signOutOfIdentityProvider: on,
        };
      });
    };

    const kept: () => unknown = (): unknown => {
      return (createSession.mock.calls[0]![0] as JSONObject)[
        "identityProviderSignOut"
      ];
    };

    beforeEach(() => {
      discovery.endSessionEndpoint = END_SESSION_ENDPOINT;
    });

    test("a browser sign-in keeps the provider, its end_session_endpoint and the ID token with the session", async () => {
      switchIs(true);

      await signIn(flow, "browser");

      expect(kept()).toEqual({
        providerType: flow.providerType,
        providerId: flow.providerId,
        endSessionEndpoint: END_SESSION_ENDPOINT,
        idToken: OIDC_ID_TOKEN,
      });
    });

    test("hands the browser no cookie that carries the ID token", async () => {
      switchIs(true);

      const { cookies } = await signIn(flow, "browser");

      expect(Object.values(cookies).join(" ")).not.toContain(OIDC_ID_TOKEN);
    });

    test("the mobile app's sign-in keeps nothing: it signs out of OneUptime alone", async () => {
      switchIs(true);

      await signIn(flow, "mobile app");

      expect(kept()).toBeUndefined();
    });

    test("a provider with the switch off keeps nothing, as every sign-in did before", async () => {
      switchIs(false);

      await signIn(flow, "browser");

      expect(kept()).toBeUndefined();
    });

    test("a provider whose discovery names no end_session_endpoint keeps nothing, and the sign-in goes ahead", async () => {
      switchIs(true);
      discovery.endSessionEndpoint = null;

      const { cookies } = await signIn(flow, "browser");

      expect(kept()).toBeUndefined();
      expect(cookies[CookieUtil.getUserTokenKey()]).toBeDefined();
    });
  },
);

/*
 * ---------------------------------------------------------------------------
 * THE SAME FOR A SAML SIGN-IN (#9603): THROUGH A PROVIDER WITH THE SWITCH ON,
 * IT KEEPS WHAT A LOGOUTREQUEST NAMES THE PERSON AND THEIR SESSION BY.
 *
 * The assertion's Name ID - its text, Format and qualifiers - and its
 * SessionIndex, read from the signed assertion, kept with the session
 * server-side, the Name ID and the SessionIndex encrypted
 * (UserSessionService.createSession). The browser gets none of it; the
 * mobile app's sign-in, and a provider without the switch, keep nothing.
 * ---------------------------------------------------------------------------
 */

const SAML_FLOWS: Array<Flow> = FLOWS.filter((flow: Flow): boolean => {
  return (
    flow.providerType === SsoProviderType.ProjectSSO ||
    flow.providerType === SsoProviderType.GlobalSSO
  );
});

describe.each(SAML_FLOWS)(
  "$name, signing people out of the provider too",
  (flow: Flow) => {
    // The provider as its row is read at the Reply URL: with or without the switch.
    const switchIs: (on: boolean) => void = (on: boolean): void => {
      const findOneBy: jest.Mock =
        flow.providerType === SsoProviderType.GlobalSSO
          ? globalSsoFindOneBy
          : projectSsoFindOneBy;
      const read: (() => Promise<unknown>) | undefined =
        findOneBy.getMockImplementation() as
          | (() => Promise<unknown>)
          | undefined;

      findOneBy.mockImplementation(async (): Promise<unknown> => {
        return {
          ...((await read?.()) as JSONObject),
          signOutOfIdentityProvider: on,
        };
      });
    };

    const kept: () => unknown = (): unknown => {
      return (createSession.mock.calls[0]![0] as JSONObject)[
        "identityProviderSignOut"
      ];
    };

    test("reads the switch with the provider", async () => {
      switchIs(true);

      await signIn(flow, "browser");

      const findOneBy: jest.Mock =
        flow.providerType === SsoProviderType.GlobalSSO
          ? globalSsoFindOneBy
          : projectSsoFindOneBy;

      expect(
        (findOneBy.mock.calls[0]![0] as { select: JSONObject }).select[
          "signOutOfIdentityProvider"
        ],
      ).toBe(true);
    });

    test("a browser sign-in keeps the provider, the Name ID as the assertion had it, and the session index", async () => {
      switchIs(true);

      await signIn(flow, "browser");

      expect(kept()).toEqual({
        providerType: flow.providerType,
        providerId: flow.providerId,
        nameId: USER_EMAIL,
        nameIdFormat: "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress",
        sessionIndex: SAML_SESSION_INDEX,
      });
    });

    test("keeps the Name ID's qualifiers, as a LogoutRequest names them back", async () => {
      switchIs(true);
      samlExtras.rawNameIdAttributes =
        ' Format="urn:oasis:names:tc:SAML:2.0:nameid-format:persistent" NameQualifier="https://idp.example.com/realms/acme" SPNameQualifier="oneuptime"';

      await signIn(flow, "browser");

      expect(kept()).toEqual({
        providerType: flow.providerType,
        providerId: flow.providerId,
        nameId: USER_EMAIL,
        nameIdFormat: "urn:oasis:names:tc:SAML:2.0:nameid-format:persistent",
        nameIdNameQualifier: "https://idp.example.com/realms/acme",
        nameIdSpNameQualifier: "oneuptime",
        sessionIndex: SAML_SESSION_INDEX,
      });
    });

    test("an assertion with no SessionIndex keeps the person alone", async () => {
      switchIs(true);
      samlExtras.sessionIndex = null;

      await signIn(flow, "browser");

      expect(kept()).toEqual({
        providerType: flow.providerType,
        providerId: flow.providerId,
        nameId: USER_EMAIL,
        nameIdFormat: "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress",
      });
    });

    test("hands the browser no cookie that carries the session index", async () => {
      switchIs(true);

      const { cookies } = await signIn(flow, "browser");

      expect(Object.values(cookies).join(" ")).not.toContain(
        SAML_SESSION_INDEX,
      );
    });

    test("the mobile app's sign-in keeps nothing: it signs out of OneUptime alone", async () => {
      switchIs(true);

      await signIn(flow, "mobile app");

      expect(kept()).toBeUndefined();
    });

    test("a provider with the switch off keeps nothing, as every sign-in did before", async () => {
      switchIs(false);

      await signIn(flow, "browser");

      expect(kept()).toBeUndefined();
    });
  },
);

/*
 * SINGLE SIGN-ON IS LEFT OUT OF TWO-FACTOR AUTHENTICATION REQUIRED OF EVERY
 * MASTER ADMIN (#13125), as it is of one person's Require Two Factor Auth:
 * the identity provider asks for its own second factor. While the server
 * requires it, a master admin signing in through the server's own SAML or
 * OpenID Connect provider is signed in with no second step after it, from
 * a browser or the mobile app, and nothing on the way asks whether one is
 * required.
 */
const GLOBAL_FLOWS: Array<Flow> = FLOWS.filter((flow: Flow): boolean => {
  return (
    flow.providerType === SsoProviderType.GlobalSSO ||
    flow.providerType === SsoProviderType.GlobalOIDC
  );
});

describe.each(GLOBAL_FLOWS)(
  "$name of a master admin, while the server requires two-factor authentication of every master admin",
  (flow: Flow) => {
    let requirementAsked: Array<jest.SpyInstance> = [];

    beforeEach(() => {
      const masterAdmin: User = existingUser();
      masterAdmin.isMasterAdmin = true;
      userFindOneBy.mockResolvedValue(masterAdmin);

      requirementAsked = [
        jest
          .spyOn(GlobalConfigService, "getRequireTwoFactorAuthForMasterAdmins")
          .mockResolvedValue(true),
        jest
          .spyOn(MasterAdminTwoFactorRequirement, "isRequiredOf")
          .mockResolvedValue(true),
        jest
          .spyOn(MasterAdminTwoFactorRequirement, "isRequiredAsMasterAdmin")
          .mockResolvedValue(true),
      ];
    });

    afterEach(() => {
      for (const spy of requirementAsked) {
        spy.mockRestore();
      }
    });

    test("from a browser, signs them in with no second step, and asks nothing of it", async () => {
      const { cookies } = await signIn(flow, "browser");
      const session: string | undefined = cookies[CookieUtil.getUserTokenKey()];

      expect(session).toBeDefined();
      expect(JSONWebToken.decodeJsonPayload(session!)).toEqual(
        expect.objectContaining({
          [PURPOSE_CLAIM]: JsonWebTokenPurpose.UserSession,
          userId: USER_ID,
          isMasterAdmin: true,
        }),
      );

      for (const asked of requirementAsked) {
        expect(asked).not.toHaveBeenCalled();
      }
    });

    test("from the mobile app, signs them in with no second step, and asks nothing of it", async () => {
      await signIn(flow, "mobile app");

      for (const asked of requirementAsked) {
        expect(asked).not.toHaveBeenCalled();
      }
    });
  },
);
