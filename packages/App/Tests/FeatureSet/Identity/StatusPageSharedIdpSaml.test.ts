import { beforeAll, beforeEach, describe, expect, test } from "@jest/globals";
import StatusPageSSORouter from "../../../FeatureSet/Identity/API/StatusPageSSO";
import {
  SAML_AUDIENCE_MISMATCH_MESSAGE,
  SAML_RECIPIENT_MISMATCH_MESSAGE,
} from "../../../FeatureSet/Identity/Utils/SSO";
import SamlServiceProviders, {
  SamlServiceProvider,
} from "../../../FeatureSet/Identity/Utils/SamlServiceProvider";
import {
  SamlKeyPair,
  buildSamlResponse,
  generateRsaKeyPair,
  minutesAfter,
  signElement,
  toBase64,
} from "./SamlTestKit";
import StatusPageSSO from "Common/Models/DatabaseModels/StatusPageSso";
import URL from "Common/Types/API/URL";
import Exception from "Common/Types/Exception/Exception";
import ObjectID from "Common/Types/ObjectID";
import {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  RequestHandler,
} from "Common/Server/Utils/Express";
import zlib from "zlib";

/*
 * TWO PRIVATE STATUS PAGES IN THE SAME PROJECT SHARING ONE SAML IDENTITY
 * PROVIDER (#5578).
 *
 * Both status pages point at the exact same Entra ID tenant signOnURL,
 * issuerURL, signing certificate, and display name. Because each status
 * page's provider has its own Entity ID (/<statusPageId>/<statusPageSsoId>)
 * and Reply URL (/identity/status-page-idp-login/<statusPageId>/<statusPageSsoId>):
 *
 *   - SP-initiated sign-in for each status page redirects to the shared
 *     signOnURL carrying its own Entity ID and Reply URL in the AuthnRequest;
 *   - a SAML response issued for Status Page A signs in only on Status Page A;
 *   - a SAML response issued for Status Page B signs in only on Status Page B;
 *   - posting Status Page A's valid response to Status Page B's Reply URL is
 *     refused, creating no private user and no session on Status Page B.
 */

const HOST: string = "oneuptime.example.com";
const SERVER: string = `https://${HOST}`;

const PROJECT_ID: ObjectID = new ObjectID(
  "55781111-0000-4000-8000-000000000001",
);
const STATUS_PAGE_A_ID: ObjectID = new ObjectID(
  "55781111-0000-4000-8000-0000000000a1",
);
const STATUS_PAGE_A_SSO_ID: ObjectID = new ObjectID(
  "55781111-0000-4000-8000-0000000000a2",
);
const STATUS_PAGE_B_ID: ObjectID = new ObjectID(
  "55781111-0000-4000-8000-0000000000b1",
);
const STATUS_PAGE_B_SSO_ID: ObjectID = new ObjectID(
  "55781111-0000-4000-8000-0000000000b2",
);

const SHARED_PROVIDER_NAME: string = "Microsoft Entra ID";
const SHARED_SIGN_ON_URL: string =
  "https://login.microsoftonline.com/11111111-2222-3333-4444-555555555555/saml2";
const SHARED_ISSUER_URL: string =
  "https://sts.windows.net/11111111-2222-3333-4444-555555555555/";
const VISITOR_EMAIL: string = "reader@customer.example.com";

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    Host: "oneuptime.example.com",
    HttpProtocol: "https://",
  };
});

const claimedAssertions: Set<string> = new Set();

jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: {
      setStringIfNotExists: (
        namespace: string,
        key: string,
      ): Promise<boolean> => {
        const fullKey: string = `${namespace}:${key}`;

        if (claimedAssertions.has(fullKey)) {
          return Promise.resolve(false);
        }

        claimedAssertions.add(fullKey);
        return Promise.resolve(true);
      },
    },
  };
});

const statusPageSsoFindOneBy: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/StatusPageSsoService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: (...args: Array<unknown>): unknown => {
        return statusPageSsoFindOneBy(...args);
      },
    },
  };
});

const privateUserFindOneBy: jest.Mock = jest.fn();
const privateUserCreate: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/StatusPagePrivateUserService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: (...args: Array<unknown>): unknown => {
        return privateUserFindOneBy(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return privateUserCreate(...args);
      },
    },
  };
});

const createLoginCodeSession: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/StatusPagePrivateUserSessionService", () => {
  return {
    __esModule: true,
    default: {
      createLoginCodeSession: (...args: Array<unknown>): unknown => {
        return createLoginCodeSession(...args);
      },
    },
  };
});

jest.mock("Common/Server/Services/StatusPageService", () => {
  return {
    __esModule: true,
    default: {
      getStatusPageFirstURL: (statusPageId: ObjectID): Promise<string> => {
        if (statusPageId.toString() === STATUS_PAGE_A_ID.toString()) {
          return Promise.resolve("https://customer-a.status.example.com");
        }

        return Promise.resolve("https://customer-b.status.example.com");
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

const sendErrorResponse: jest.Mock = jest.fn();
const responseRedirect: jest.Mock = jest.fn();

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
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

interface RouteLayer {
  route?:
    | {
        path: string;
        methods: Record<string, boolean>;
        stack: Array<{ handle: RequestHandler }>;
      }
    | undefined;
}

type AsyncRouteHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void>;

function handlerFor(
  router: ExpressRouter,
  method: string,
  routePath: string,
): AsyncRouteHandler {
  const layers: Array<RouteLayer> = (
    router as unknown as { stack: Array<RouteLayer> }
  ).stack;

  const layer: RouteLayer | undefined = layers.find((candidate: RouteLayer) => {
    return (
      candidate.route?.path === routePath &&
      Boolean(candidate.route.methods[method.toLowerCase()])
    );
  });

  if (!layer?.route) {
    throw new Error(`${method} ${routePath} is not registered`);
  }

  const handle: RequestHandler =
    layer.route.stack[layer.route.stack.length - 1]!.handle;

  return async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    await Promise.resolve(handle(req, res, next));
  };
}

function buildStoredSso(data: {
  id: ObjectID;
  statusPageId: ObjectID;
  certificatePem: string;
}): StatusPageSSO {
  const record: StatusPageSSO = new StatusPageSSO();
  record._id = data.id.toString();
  record.projectId = PROJECT_ID;
  record.statusPageId = data.statusPageId;
  record.name = SHARED_PROVIDER_NAME;
  record.signOnURL = URL.fromString(SHARED_SIGN_ON_URL);
  record.issuerURL = SHARED_ISSUER_URL;
  record.publicCertificate = data.certificatePem;
  record.isEnabled = true;

  return record;
}

function decodeSamlRequest(redirectUrl: URL): string {
  const parsed: globalThis.URL = new globalThis.URL(redirectUrl.toString());
  const samlRequest: string | null = parsed.searchParams.get("SAMLRequest");

  if (!samlRequest) {
    throw new Error("Redirect URL did not carry a SAMLRequest parameter");
  }

  return zlib
    .inflateRawSync(Buffer.from(samlRequest, "base64"))
    .toString("utf8");
}

let sharedIdpKeys: SamlKeyPair;
let responseSeq: number = 0;

function signSamlResponseFor(sp: SamlServiceProvider): string {
  responseSeq++;

  return toBase64(
    signElement(
      buildSamlResponse({
        issuer: SHARED_ISSUER_URL,
        email: VISITOR_EMAIL,
        issuedAt: minutesAfter(new Date(), 0),
        responseId: `_shared_idp_resp_${responseSeq}`,
        assertionId: `_shared_idp_assert_${responseSeq}`,
        audienceRestrictions: [[sp.entityId]],
        recipient: sp.replyUrl,
        destination: sp.replyUrl,
      }),
      "Assertion",
      sharedIdpKeys.privateKey,
    ),
  );
}

beforeAll(() => {
  sharedIdpKeys = generateRsaKeyPair();
});

beforeEach(() => {
  jest.clearAllMocks();
  claimedAssertions.clear();

  const providers: Array<StatusPageSSO> = [
    buildStoredSso({
      id: STATUS_PAGE_A_SSO_ID,
      statusPageId: STATUS_PAGE_A_ID,
      certificatePem: sharedIdpKeys.publicKey,
    }),
    buildStoredSso({
      id: STATUS_PAGE_B_SSO_ID,
      statusPageId: STATUS_PAGE_B_ID,
      certificatePem: sharedIdpKeys.publicKey,
    }),
  ];

  statusPageSsoFindOneBy.mockImplementation(
    async (args: {
      query: { statusPageId?: ObjectID; _id?: string; isEnabled?: boolean };
    }): Promise<StatusPageSSO | null> => {
      const match: StatusPageSSO | undefined = providers.find(
        (candidate: StatusPageSSO): boolean => {
          return (
            candidate.statusPageId?.toString() ===
              args.query.statusPageId?.toString() &&
            candidate._id === args.query._id &&
            candidate.isEnabled === args.query.isEnabled
          );
        },
      );

      return match ?? null;
    },
  );

  privateUserFindOneBy.mockResolvedValue(null);
  privateUserCreate.mockImplementation(
    async (args: { data: Record<string, unknown> }): Promise<unknown> => {
      return {
        ...args.data,
        id: new ObjectID("55781111-0000-4000-8000-000000000999"),
        _id: "55781111-0000-4000-8000-000000000999",
      };
    },
  );
  createLoginCodeSession.mockImplementation(
    async (args: { statusPageId: ObjectID }): Promise<unknown> => {
      return {
        refreshToken: `login-code-${args.statusPageId.toString()}`,
      };
    },
  );
});

describe("Two status pages in one project sharing one SAML identity provider", () => {
  const startHandler: AsyncRouteHandler = handlerFor(
    StatusPageSSORouter,
    "get",
    "/status-page-sso/:statusPageId/:statusPageSsoId",
  );
  const acsHandler: AsyncRouteHandler = handlerFor(
    StatusPageSSORouter,
    "post",
    "/status-page-idp-login/:statusPageId/:statusPageSsoId",
  );

  const spA: SamlServiceProvider = SamlServiceProviders.forStatusPageSso({
    statusPageId: STATUS_PAGE_A_ID,
    statusPageSsoId: STATUS_PAGE_A_SSO_ID,
  });
  const spB: SamlServiceProvider = SamlServiceProviders.forStatusPageSso({
    statusPageId: STATUS_PAGE_B_ID,
    statusPageSsoId: STATUS_PAGE_B_SSO_ID,
  });

  test("SP-initiated login for each status page targets the shared signOnURL with distinct Entity IDs and Reply URLs", async () => {
    const reqA: ExpressRequest = {
      params: {
        statusPageId: STATUS_PAGE_A_ID.toString(),
        statusPageSsoId: STATUS_PAGE_A_SSO_ID.toString(),
      },
      headers: {},
    } as unknown as ExpressRequest;

    const reqB: ExpressRequest = {
      params: {
        statusPageId: STATUS_PAGE_B_ID.toString(),
        statusPageSsoId: STATUS_PAGE_B_SSO_ID.toString(),
      },
      headers: {},
    } as unknown as ExpressRequest;

    const res: ExpressResponse = {} as ExpressResponse;
    const next: jest.Mock = jest.fn();

    await startHandler(reqA, res, next);
    await startHandler(reqB, res, next);

    expect(next).not.toHaveBeenCalled();
    expect(sendErrorResponse).not.toHaveBeenCalled();
    expect(responseRedirect).toHaveBeenCalledTimes(2);

    const urlA: URL = responseRedirect.mock.calls[0]![2] as URL;
    const urlB: URL = responseRedirect.mock.calls[1]![2] as URL;

    expect(urlA.toString().startsWith(`${SHARED_SIGN_ON_URL}?`)).toBe(true);
    expect(urlB.toString().startsWith(`${SHARED_SIGN_ON_URL}?`)).toBe(true);

    const xmlA: string = decodeSamlRequest(urlA);
    const xmlB: string = decodeSamlRequest(urlB);

    expect(xmlA).toContain(spA.entityId);
    expect(xmlA).toContain(spA.replyUrl);
    expect(xmlA).not.toContain(STATUS_PAGE_B_ID.toString());

    expect(xmlB).toContain(spB.entityId);
    expect(xmlB).toContain(spB.replyUrl);
    expect(xmlB).not.toContain(STATUS_PAGE_A_ID.toString());

    expect(spA.entityId).toBe(
      `${SERVER}/${STATUS_PAGE_A_ID.toString()}/${STATUS_PAGE_A_SSO_ID.toString()}`,
    );
    expect(spB.entityId).toBe(
      `${SERVER}/${STATUS_PAGE_B_ID.toString()}/${STATUS_PAGE_B_SSO_ID.toString()}`,
    );
  });

  test("each status page accepts a SAML response issued for its own Entity ID and Reply URL", async () => {
    const res: ExpressResponse = {} as ExpressResponse;
    const next: jest.Mock = jest.fn();

    await acsHandler(
      {
        params: {
          statusPageId: STATUS_PAGE_A_ID.toString(),
          statusPageSsoId: STATUS_PAGE_A_SSO_ID.toString(),
        },
        body: { SAMLResponse: signSamlResponseFor(spA) },
        headers: {},
      } as unknown as ExpressRequest,
      res,
      next,
    );

    await acsHandler(
      {
        params: {
          statusPageId: STATUS_PAGE_B_ID.toString(),
          statusPageSsoId: STATUS_PAGE_B_SSO_ID.toString(),
        },
        body: { SAMLResponse: signSamlResponseFor(spB) },
        headers: {},
      } as unknown as ExpressRequest,
      res,
      next,
    );

    expect(next).not.toHaveBeenCalled();
    expect(sendErrorResponse).not.toHaveBeenCalled();
    expect(createLoginCodeSession).toHaveBeenCalledTimes(2);

    const sessionCallA: Record<string, unknown> = createLoginCodeSession.mock
      .calls[0]![0] as Record<string, unknown>;
    const sessionCallB: Record<string, unknown> = createLoginCodeSession.mock
      .calls[1]![0] as Record<string, unknown>;

    expect(String(sessionCallA["statusPageId"])).toBe(
      STATUS_PAGE_A_ID.toString(),
    );
    expect(String(sessionCallA["statusPageSsoId"])).toBe(
      STATUS_PAGE_A_SSO_ID.toString(),
    );
    expect(String(sessionCallB["statusPageId"])).toBe(
      STATUS_PAGE_B_ID.toString(),
    );
    expect(String(sessionCallB["statusPageSsoId"])).toBe(
      STATUS_PAGE_B_SSO_ID.toString(),
    );

    expect(String(responseRedirect.mock.calls[0]![2])).toContain(
      "https://customer-a.status.example.com",
    );
    expect(String(responseRedirect.mock.calls[1]![2])).toContain(
      "https://customer-b.status.example.com",
    );
  });

  test("refuses a valid response signed by the shared IdP for Status Page A when posted to Status Page B", async () => {
    const res: ExpressResponse = {} as ExpressResponse;
    const next: jest.Mock = jest.fn();

    await acsHandler(
      {
        params: {
          statusPageId: STATUS_PAGE_B_ID.toString(),
          statusPageSsoId: STATUS_PAGE_B_SSO_ID.toString(),
        },
        body: { SAMLResponse: signSamlResponseFor(spA) },
        headers: {},
      } as unknown as ExpressRequest,
      res,
      next,
    );

    expect(next).not.toHaveBeenCalled();
    expect(responseRedirect).not.toHaveBeenCalled();
    expect(privateUserCreate).not.toHaveBeenCalled();
    expect(createLoginCodeSession).not.toHaveBeenCalled();
    expect(sendErrorResponse).toHaveBeenCalledTimes(1);

    const error: Exception = sendErrorResponse.mock.calls[0]![2] as Exception;
    expect([
      SAML_AUDIENCE_MISMATCH_MESSAGE,
      SAML_RECIPIENT_MISMATCH_MESSAGE,
    ]).toContain(error.message);
  });
});
