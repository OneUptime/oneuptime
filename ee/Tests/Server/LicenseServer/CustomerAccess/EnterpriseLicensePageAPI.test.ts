import {
  afterAll,
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

type AsyncMockFunction = (...args: Array<unknown>) => Promise<unknown>;

const mockEnterpriseLicenseService: {
  findOneById: ReturnType<typeof jest.fn<AsyncMockFunction>>;
  findBy: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  findOneById: jest.fn<AsyncMockFunction>(),
  findBy: jest.fn<AsyncMockFunction>(),
};
const mockEnterpriseLicenseInstanceService: {
  findBy: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  findBy: jest.fn<AsyncMockFunction>(),
};
const mockMailService: {
  sendMail: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  sendMail: jest.fn<AsyncMockFunction>(),
};
const mockCaptcha: {
  verifyCaptcha: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  verifyCaptcha: jest.fn<AsyncMockFunction>(),
};
const mockPublicMessageRateLimit: {
  assertMaySend: ReturnType<typeof jest.fn<AsyncMockFunction>>;
  forEmail: ReturnType<typeof jest.fn>;
  setRetryAfterFor: ReturnType<typeof jest.fn>;
} = {
  assertMaySend: jest.fn<AsyncMockFunction>(),
  forEmail: jest.fn((email: unknown): unknown => {
    return { kind: "email", value: String(email) };
  }),
  setRetryAfterFor: jest.fn(),
};

jest.mock("Common/Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("Common/Tests/Server/Enterprise/TestBillingFlag") =
    jest.requireActual(
      "Common/Tests/Server/Enterprise/TestBillingFlag",
    ) as typeof import("Common/Tests/Server/Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

jest.mock("Common/Server/Utils/Express", () => {
  const helpers: typeof import("Common/Tests/Server/API/Helpers") =
    jest.requireActual(
      "Common/Tests/Server/API/Helpers",
    ) as typeof import("Common/Tests/Server/API/Helpers");

  return {
    getRouter: () => {
      return helpers.mockRouter;
    },
    getClientIp: (): string => {
      return "203.0.113.7";
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendJsonObjectResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      sendEmptySuccessResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/EnterpriseLicenseService", () => {
  return { __esModule: true, default: mockEnterpriseLicenseService };
});

jest.mock("Common/Server/Services/EnterpriseLicenseInstanceService", () => {
  return { __esModule: true, default: mockEnterpriseLicenseInstanceService };
});

jest.mock("Common/Server/Services/EnterpriseLicenseActivityService", () => {
  const kit: typeof import("./CustomerAccessTestKit") = jest.requireActual(
    "./CustomerAccessTestKit",
  ) as typeof import("./CustomerAccessTestKit");

  return { __esModule: true, default: kit.fakeActivities };
});

jest.mock("Common/Server/Services/EnterpriseLicenseAccessLinkService", () => {
  const kit: typeof import("./CustomerAccessTestKit") = jest.requireActual(
    "./CustomerAccessTestKit",
  ) as typeof import("./CustomerAccessTestKit");

  return { __esModule: true, default: kit.fakeAccessLinks };
});

jest.mock("Common/Server/Services/MailService", () => {
  return { __esModule: true, default: mockMailService };
});

jest.mock("Common/Server/Utils/Captcha", () => {
  return { __esModule: true, default: mockCaptcha };
});

jest.mock("Common/Server/Utils/RateLimit/PublicMessageRateLimit", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/RateLimit/PublicMessageRateLimit",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: mockPublicMessageRateLimit,
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseInstance from "Common/Models/DatabaseModels/EnterpriseLicenseInstance";
import { NextFunction, OneUptimeRequest } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import { PublicMessageKind } from "Common/Server/Utils/RateLimit/PublicMessageRateLimit";
import Response from "Common/Server/Utils/Response";
import { setTestBillingEnabled } from "Common/Tests/Server/Enterprise/TestBillingFlag";
import { mockRouter } from "Common/Tests/Server/API/Helpers";
import OneUptimeDate from "Common/Types/Date";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import {
  EnterpriseLicensePageApiRoutes,
  EnterpriseLicensePageDetails,
  MAX_SELF_SERVED_OFFLINE_INSTALLATIONS,
} from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import { ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS } from "Common/Types/EnterpriseLicense/EnterpriseLicensePeriods";
import BadDataException from "Common/Types/Exception/BadDataException";
import Exception from "Common/Types/Exception/Exception";
import NotFoundException from "Common/Types/Exception/NotFoundException";
import TooManyRequestsException from "Common/Types/Exception/TooManyRequestsException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import EnterpriseLicensePageAPI, {
  LINK_DOES_NOT_WORK_MESSAGE,
} from "../../../../Server/LicenseServer/CustomerAccess/EnterpriseLicensePageAPI";
import LicensePageLinks, {
  LicensePageLink,
} from "../../../../Server/LicenseServer/CustomerAccess/LicensePageLinks";
import LicenseSigner, {
  ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY_ENV,
} from "../../../../Server/LicenseServer/LicenseSigner";
import { setTrustedLicenseKeysForTests } from "../../../../Server/License/TrustedLicenseKeys";
import {
  collectLoggedText,
  decodeTokenPart,
  generateEd25519KeyPair,
  TestKeyPair,
  toPrivatePem,
  toTrustedKey,
} from "../LicenseServerTestKit";
import {
  fakeAccessLinks,
  fakeActivities,
  resetFakeStores,
  setStoreTime,
  StoredRow,
} from "./CustomerAccessTestKit";

/*
 * THE ENTERPRISE LICENSE PAGE'S ROUTES (#13779).
 *
 * Anybody can call them; a link's token, in the body, is what lets them
 * in. So: a token that opens nothing opens nothing the same way whatever
 * the reason; nothing is cached; the key is recorded each time it is
 * shown and never logged; offline tokens are capped per license; and
 * asking for a link answers the same for every address, before it looks.
 */

type MockedFn = ReturnType<typeof jest.fn>;

const sendJsonObjectResponseMock: MockedFn =
  Response.sendJsonObjectResponse as unknown as MockedFn;
const sendEmptySuccessResponseMock: MockedFn =
  Response.sendEmptySuccessResponse as unknown as MockedFn;

const NOW: Date = new Date("2026-09-02T12:00:00.000Z");
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const LICENSE_ID: string = "4a1f0c2d-5e6b-4c7d-8e9f-a0b1c2d3e4f5";
const LICENSE_KEY: string = "acme-license-key-0123456789";
const EXPIRES_AT: Date = new Date("2027-09-01T00:00:00.000Z");
const INSTANCE_ID: string = "0b6d8f7e-1c2a-4e3b-9d4f-5a6b7c8d9e0f";
const SIGNING_KEY: TestKeyPair = generateEd25519KeyPair();

let license: EnterpriseLicense | null;

const makeLicense: (
  overrides?: Record<string, unknown>,
) => EnterpriseLicense = (
  overrides?: Record<string, unknown>,
): EnterpriseLicense => {
  return Object.assign(new EnterpriseLicense(), {
    _id: LICENSE_ID,
    companyName: "Acme Inc",
    email: "buyer@acme.com",
    otherContactEmails: "it@acme.com",
    licenseKey: LICENSE_KEY,
    expiresAt: EXPIRES_AT,
    userLimit: 100,
    isEvaluationLicense: false,
    canBeWhiteLabelled: true,
    ...(overrides || {}),
  });
};

interface CallResult {
  next: MockedFn;
  headers: Record<string, string>;
}

const call: (path: string, body: unknown) => Promise<CallResult> = async (
  path: string,
  body: unknown,
): Promise<CallResult> => {
  const next: MockedFn = jest.fn();
  const headers: Record<string, string> = {};

  await mockRouter.match("post", path).handlerFunction(
    {
      body,
      headers: {
        "user-agent": "Mozilla/5.0 (X11; Linux x86_64) Firefox/131.0",
      },
      socket: { remoteAddress: "203.0.113.7" },
    } as unknown as OneUptimeRequest,
    {
      setHeader: (name: string, value: string): void => {
        headers[name] = value;
      },
    } as never,
    next as unknown as NextFunction,
  );

  return { next, headers };
};

const errorOf: (result: CallResult) => Exception = (
  result: CallResult,
): Exception => {
  expect(result.next).toHaveBeenCalledTimes(1);

  return result.next.mock.calls[0]?.[0] as Exception;
};

const answer: () => JSONObject = (): JSONObject => {
  expect(sendJsonObjectResponseMock).toHaveBeenCalledTimes(1);

  return sendJsonObjectResponseMock.mock.calls[0]?.[2] as JSONObject;
};

const newLink: (email?: string) => Promise<LicensePageLink> = async (
  email: string = "buyer@acme.com",
): Promise<LicensePageLink> => {
  return await LicensePageLinks.create({
    licenseId: new ObjectID(LICENSE_ID),
    email,
    now: NOW,
  });
};

const useSigningKey: (enabled: boolean) => void = (enabled: boolean): void => {
  if (enabled) {
    process.env[ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY_ENV] =
      toPrivatePem(SIGNING_KEY);
    setTrustedLicenseKeysForTests([toTrustedKey(SIGNING_KEY)]);
  } else {
    delete process.env[ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY_ENV];
    setTrustedLicenseKeysForTests(null);
  }

  LicenseSigner.resetForTests();
  LicenseSigner.init();
};

new EnterpriseLicensePageAPI();

beforeEach(() => {
  jest.clearAllMocks();
  resetFakeStores();
  setStoreTime(NOW);
  setTestBillingEnabled(true);
  useSigningKey(true);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

  license = makeLicense();
  mockEnterpriseLicenseService.findOneById.mockImplementation(
    async (): Promise<unknown> => {
      return license;
    },
  );
  mockEnterpriseLicenseService.findBy.mockImplementation(
    async (...args: Array<unknown>): Promise<unknown> => {
      const query: Record<string, unknown> = (
        args[0] as { query: Record<string, unknown> }
      ).query;

      if (!license) {
        return [];
      }

      if (query["email"]) {
        return String(query["email"]) === String(license.email)
          ? [license]
          : [];
      }

      // The search of the other contacts finds the license by its text.
      return license.otherContactEmails ? [license] : [];
    },
  );
  mockEnterpriseLicenseInstanceService.findBy.mockResolvedValue([
    Object.assign(new EnterpriseLicenseInstance(), {
      _id: "11111111-2222-4333-8444-555555555555",
      createdAt: new Date(NOW.getTime() - 30 * DAY_IN_MS),
      host: "oneuptime.acme.com",
      oneuptimeVersion: "14.2.0",
      userCount: 12,
      lastReportedAt: new Date(NOW.getTime() - 60 * 60 * 1000),
    }),
  ]);
  mockMailService.sendMail.mockResolvedValue({
    isSuccess: (): boolean => {
      return true;
    },
  });
  mockCaptcha.verifyCaptcha.mockResolvedValue(undefined);
  mockPublicMessageRateLimit.assertMaySend.mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

afterAll(() => {
  setTestBillingEnabled(false);
  delete process.env[ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY_ENV];
  setTrustedLicenseKeysForTests(null);
  LicenseSigner.resetForTests();
});

const TOKEN_ROUTES: Array<string> = [
  EnterpriseLicensePageApiRoutes.details,
  EnterpriseLicensePageApiRoutes.licenseKey,
  EnterpriseLicensePageApiRoutes.offlineToken,
];

describe("a link that opens nothing", () => {
  const cases: Array<[string, () => Promise<unknown>]> = [
    [
      "no token",
      async (): Promise<unknown> => {
        return {};
      },
    ],
    [
      "a value that is not a token",
      async (): Promise<unknown> => {
        return { token: "../../etc/passwd" };
      },
    ],
    [
      "a token never made",
      async (): Promise<unknown> => {
        return { token: LicensePageLinks.generateToken() };
      },
    ],
    [
      "an expired link",
      async (): Promise<unknown> => {
        const link: LicensePageLink = await LicensePageLinks.create({
          licenseId: new ObjectID(LICENSE_ID),
          email: "buyer@acme.com",
          now: new Date(NOW.getTime() - 15 * DAY_IN_MS),
        });

        return { token: link.token };
      },
    ],
    [
      "a revoked link",
      async (): Promise<unknown> => {
        const link: LicensePageLink = await newLink();
        await LicensePageLinks.revokeAll({
          licenseId: new ObjectID(LICENSE_ID),
          now: NOW,
        });

        return { token: link.token };
      },
    ],
    [
      "a link of an address that is no longer a contact",
      async (): Promise<unknown> => {
        const link: LicensePageLink = await newLink("it@acme.com");
        license = makeLicense({ otherContactEmails: "" });

        return { token: link.token };
      },
    ],
    [
      "a link of a deleted license",
      async (): Promise<unknown> => {
        const link: LicensePageLink = await newLink();
        license = null;

        return { token: link.token };
      },
    ],
  ];

  for (const [label, makeBody] of cases) {
    test(`${label}: the same 404 on every route, never cached, and nothing shown`, async () => {
      const body: unknown = await makeBody();

      for (const path of TOKEN_ROUTES) {
        const result: CallResult = await call(path, {
          ...(body as Record<string, unknown>),
          instanceId: INSTANCE_ID,
        });
        const error: Exception = errorOf(result);

        expect({
          path,
          isNotFound: error instanceof NotFoundException,
        }).toEqual({ path, isNotFound: true });
        expect(error.message).toBe(LINK_DOES_NOT_WORK_MESSAGE);
        expect(result.headers["Cache-Control"]).toBe("no-store");
      }

      expect(sendJsonObjectResponseMock).not.toHaveBeenCalled();
      expect(fakeActivities.rows).toEqual([]);
    });
  }

  test("on a self-hosted installation, which issues no licenses, every link opens nothing", async () => {
    const link: LicensePageLink = await newLink();
    setTestBillingEnabled(false);

    const error: Exception = errorOf(
      await call(EnterpriseLicensePageApiRoutes.details, { token: link.token }),
    );

    expect(error).toBeInstanceOf(NotFoundException);
    expect(error.message).toBe(LINK_DOES_NOT_WORK_MESSAGE);
  });

  test("the token is read from the body only: a route never takes it in its address", () => {
    for (const path of Object.values(EnterpriseLicensePageApiRoutes)) {
      expect(path).not.toContain(":");
      expect(mockRouter.match("post", path)).toBeDefined();
    }

    expect(
      mockRouter.routes.some((route: { method: string; uri: string }) => {
        return (
          route.method === "GET" &&
          route.uri.includes("enterprise-license-page")
        );
      }),
    ).toBe(false);
  });
});

describe("the license's details", () => {
  test("what the page shows: the license, its use and its installations - the key masked", async () => {
    const link: LicensePageLink = await newLink("it@acme.com");
    const result: CallResult = await call(
      EnterpriseLicensePageApiRoutes.details,
      { token: link.token },
    );

    expect(result.next).not.toHaveBeenCalled();
    expect(result.headers["Cache-Control"]).toBe("no-store");

    const details: EnterpriseLicensePageDetails =
      answer() as unknown as EnterpriseLicensePageDetails;

    expect(details).toEqual({
      companyName: "Acme Inc",
      maskedLicenseKey: "acme••••6789",
      expiresAt: EXPIRES_AT.toISOString(),
      graceEndsAt: new Date(
        EXPIRES_AT.getTime() +
          ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS * DAY_IN_MS,
      ).toISOString(),
      isEvaluation: false,
      canBeWhiteLabelled: true,
      userLimit: 100,
      userCount: 12,
      installations: [
        {
          host: "oneuptime.acme.com",
          version: "14.2.0",
          userCount: 12,
          lastReportedAt: new Date(
            NOW.getTime() - 60 * 60 * 1000,
          ).toISOString(),
        },
      ],
      canIssueOfflineTokens: true,
      offlineInstallations: [],
      offlineInstallationsLeft: MAX_SELF_SERVED_OFFLINE_INSTALLATIONS,
      viewerEmail: "it@acme.com",
      linkExpiresAt: link.expiresAt.toISOString(),
    });
    expect(JSON.stringify(details)).not.toContain(LICENSE_KEY);
  });

  test("records when the link was last used, and nothing in the license's activity", async () => {
    const link: LicensePageLink = await newLink();

    await call(EnterpriseLicensePageApiRoutes.details, { token: link.token });

    expect(fakeAccessLinks.rows[0]!["lastUsedAt"]).toEqual(NOW);
    expect(fakeActivities.rows).toEqual([]);
  });

  test("says when offline license tokens cannot be issued", async () => {
    useSigningKey(false);
    const link: LicensePageLink = await newLink();

    await call(EnterpriseLicensePageApiRoutes.details, { token: link.token });

    expect(answer()["canIssueOfflineTokens"]).toBe(false);
  });
});

describe("the license key", () => {
  test("is answered, never cached, and recorded with who asked - and never logged", async () => {
    const link: LicensePageLink = await newLink("it@acme.com");
    const result: CallResult = await call(
      EnterpriseLicensePageApiRoutes.licenseKey,
      { token: link.token, action: "copy" },
    );

    expect(result.headers["Cache-Control"]).toBe("no-store");
    expect(answer()).toEqual({ licenseKey: LICENSE_KEY });
    expect(fakeActivities.rows).toHaveLength(1);
    expect(fakeActivities.rows[0]).toMatchObject({
      activityType: EnterpriseLicenseActivityType.LicenseKeyShown,
      licenseExpiresAt: EXPIRES_AT,
    });
    expect(String(fakeActivities.rows[0]!["actorEmail"])).toBe("it@acme.com");
    expect(JSON.stringify(fakeActivities.rows)).not.toContain(LICENSE_KEY);

    const logged: string = collectLoggedText([
      logger.info as never,
      logger.warn as never,
      logger.error as never,
      logger.debug as never,
    ]);

    expect(logged).toContain("(copy)");
    expect(logged).not.toContain(LICENSE_KEY);
    expect(logged).not.toContain(link.token);
  });

  test("an action it does not know is read as showing the key", async () => {
    const link: LicensePageLink = await newLink();

    await call(EnterpriseLicensePageApiRoutes.licenseKey, {
      token: link.token,
      action: "<script>",
    });

    expect(collectLoggedText([logger.info as never])).toContain("(show)");
  });

  test("each time it is shown is recorded", async () => {
    const link: LicensePageLink = await newLink();

    await call(EnterpriseLicensePageApiRoutes.licenseKey, {
      token: link.token,
    });
    await call(EnterpriseLicensePageApiRoutes.licenseKey, {
      token: link.token,
      action: "download",
    });

    expect(fakeActivities.rows).toHaveLength(2);
  });
});

describe("an offline license token", () => {
  test("is signed for the installation asked for, and recorded with it", async () => {
    const link: LicensePageLink = await newLink();
    const result: CallResult = await call(
      EnterpriseLicensePageApiRoutes.offlineToken,
      { token: link.token, instanceId: INSTANCE_ID.toUpperCase() },
    );

    expect(result.next).not.toHaveBeenCalled();
    expect(result.headers["Cache-Control"]).toBe("no-store");

    const issued: JSONObject = answer();

    expect(issued["instanceId"]).toBe(INSTANCE_ID);
    expect(issued["expiresAt"]).toBe(EXPIRES_AT.toISOString());
    expect(decodeTokenPart(issued["token"] as string, 0)["alg"]).toBe("EdDSA");
    expect(decodeTokenPart(issued["token"] as string, 1)["instanceId"]).toBe(
      INSTANCE_ID,
    );
    expect(fakeActivities.rows).toHaveLength(1);
    expect(fakeActivities.rows[0]).toMatchObject({
      activityType: EnterpriseLicenseActivityType.OfflineTokenIssued,
      instanceId: INSTANCE_ID,
    });
    expect(
      collectLoggedText([logger.info as never, logger.error as never]),
    ).not.toContain(issued["token"] as string);
  });

  test("refuses what is not an instance ID", async () => {
    const link: LicensePageLink = await newLink();

    const error: Exception = errorOf(
      await call(EnterpriseLicensePageApiRoutes.offlineToken, {
        token: link.token,
        instanceId: "not-an-instance",
      }),
    );

    expect(error).toBeInstanceOf(BadDataException);
    expect(fakeActivities.rows).toEqual([]);
  });

  test(`for up to ${MAX_SELF_SERVED_OFFLINE_INSTALLATIONS} installations; past that, OneUptime issues them - but an installation that had one gets a new one`, async () => {
    const link: LicensePageLink = await newLink();
    const instanceIds: Array<string> = [];

    for (let i: number = 0; i < MAX_SELF_SERVED_OFFLINE_INSTALLATIONS; i++) {
      const instanceId: string = `00000000-0000-4000-8000-${String(i).padStart(12, "0")}`;
      instanceIds.push(instanceId);
      const result: CallResult = await call(
        EnterpriseLicensePageApiRoutes.offlineToken,
        { token: link.token, instanceId },
      );
      expect({ i, error: result.next.mock.calls.length }).toEqual({
        i,
        error: 0,
      });
    }

    const refused: Exception = errorOf(
      await call(EnterpriseLicensePageApiRoutes.offlineToken, {
        token: link.token,
        instanceId: INSTANCE_ID,
      }),
    );

    expect(refused).toBeInstanceOf(BadDataException);
    expect(refused.message).toBe(
      `This license has offline license tokens for ${MAX_SELF_SERVED_OFFLINE_INSTALLATIONS} installations already. To add another installation, write to sales@oneuptime.com.`,
    );

    const renewed: CallResult = await call(
      EnterpriseLicensePageApiRoutes.offlineToken,
      { token: link.token, instanceId: instanceIds[3] },
    );

    expect(renewed.next).not.toHaveBeenCalled();
  });

  test("lists the installations that have one, each once, newest first", async () => {
    const link: LicensePageLink = await newLink();
    const otherInstance: string = "11111111-2222-4333-8444-555555555555";

    setStoreTime(new Date(NOW.getTime() - 2 * DAY_IN_MS));
    await call(EnterpriseLicensePageApiRoutes.offlineToken, {
      token: link.token,
      instanceId: INSTANCE_ID,
    });
    setStoreTime(new Date(NOW.getTime() - DAY_IN_MS));
    await call(EnterpriseLicensePageApiRoutes.offlineToken, {
      token: link.token,
      instanceId: otherInstance,
    });
    setStoreTime(NOW);
    await call(EnterpriseLicensePageApiRoutes.offlineToken, {
      token: link.token,
      instanceId: INSTANCE_ID,
    });

    sendJsonObjectResponseMock.mockClear();
    await call(EnterpriseLicensePageApiRoutes.details, { token: link.token });

    expect(answer()["offlineInstallations"]).toEqual([
      { instanceId: INSTANCE_ID, lastIssuedAt: NOW.toISOString() },
      {
        instanceId: otherInstance,
        lastIssuedAt: new Date(NOW.getTime() - DAY_IN_MS).toISOString(),
      },
    ]);
    expect(answer()["offlineInstallationsLeft"]).toBe(
      MAX_SELF_SERVED_OFFLINE_INSTALLATIONS - 2,
    );
  });

  test("cannot be issued while OneUptime cannot sign them", async () => {
    useSigningKey(false);
    const link: LicensePageLink = await newLink();

    const error: Exception = errorOf(
      await call(EnterpriseLicensePageApiRoutes.offlineToken, {
        token: link.token,
        instanceId: INSTANCE_ID,
      }),
    );

    expect(error).toBeInstanceOf(BadDataException);
    expect(fakeActivities.rows).toEqual([]);
  });
});

describe("asking for a new link", () => {
  const ask: (body: unknown) => Promise<CallResult> = async (
    body: unknown,
  ): Promise<CallResult> => {
    const sending: ReturnType<typeof jest.spyOn> = jest.spyOn(
      EnterpriseLicensePageAPI,
      "sendRequestedLinks",
    );
    const result: CallResult = await call(
      EnterpriseLicensePageApiRoutes.requestLink,
      body,
    );

    // The emails go after the answer, from the next turn: wait for them.
    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });

    for (const sent of sending.mock.results) {
      await (sent.value as Promise<unknown>);
    }

    return result;
  };

  test("answers the same for a contact and for anybody else, before it looks the address up", async () => {
    const lookupsWhenAnswered: Array<number> = [];
    sendEmptySuccessResponseMock.mockImplementation((): void => {
      lookupsWhenAnswered.push(
        mockEnterpriseLicenseService.findBy.mock.calls.length,
      );
    });

    const contact: CallResult = await ask({ email: "IT@acme.com" });
    const stranger: CallResult = await ask({ email: "someone@example.com" });

    expect(contact.next).not.toHaveBeenCalled();
    expect(stranger.next).not.toHaveBeenCalled();
    expect(sendEmptySuccessResponseMock).toHaveBeenCalledTimes(2);
    expect(lookupsWhenAnswered).toEqual([0, 2]);
    expect(contact.headers["Cache-Control"]).toBe("no-store");
  });

  test("emails a contact a link of their own, saying when and from where it was asked for", async () => {
    await ask({ email: "it@acme.com" });

    expect(mockMailService.sendMail).toHaveBeenCalledTimes(1);

    const mail: {
      toEmail: { toString: () => string };
      templateType: EmailTemplateType;
      vars: Record<string, string>;
    } = mockMailService.sendMail.mock.calls[0]?.[0] as never;

    expect(mail.toEmail.toString()).toBe("it@acme.com");
    expect(mail.templateType).toBe(EmailTemplateType.EnterpriseLicensePageLink);
    expect(mail.vars["licensePageUrl"]).toMatch(
      /\/accounts\/enterprise-license\/[0-9a-f]{64}$/,
    );
    expect(mail.vars["requestedAt"]).toBeTruthy();
    expect(mail.vars["requestDevice"]).toBeTruthy();
    expect(fakeAccessLinks.rows).toHaveLength(1);
    expect(String(fakeAccessLinks.rows[0]!["email"])).toBe("it@acme.com");
    expect(fakeActivities.rows[0]).toMatchObject({
      activityType: EnterpriseLicenseActivityType.PageLinkEmail,
      recipients: ["it@acme.com"],
    });
  });

  test("emails nobody else", async () => {
    await ask({ email: "someone@example.com" });
    await ask({ email: "acme.com@example.com" });

    expect(mockMailService.sendMail).not.toHaveBeenCalled();
    expect(fakeAccessLinks.rows).toEqual([]);
  });

  test("a search that finds an address inside another is not a contact", async () => {
    license = makeLicense({ otherContactEmails: "ops-it@acme.com" });

    await ask({ email: "it@acme.com" });

    expect(mockMailService.sendMail).not.toHaveBeenCalled();
  });

  test("checks the captcha, with the caller's address, before anything", async () => {
    await ask({ email: "it@acme.com", captchaToken: "captcha-answer" });

    expect(mockCaptcha.verifyCaptcha).toHaveBeenCalledWith({
      token: "captcha-answer",
      remoteIp: "203.0.113.7",
    });
  });

  test("a captcha that fails sends nothing", async () => {
    mockCaptcha.verifyCaptcha.mockRejectedValue(
      new BadDataException("The captcha was not solved."),
    );

    const result: CallResult = await ask({ email: "it@acme.com" });

    expect(errorOf(result)).toBeInstanceOf(BadDataException);
    expect(mockPublicMessageRateLimit.assertMaySend).not.toHaveBeenCalled();
    expect(mockMailService.sendMail).not.toHaveBeenCalled();
  });

  test("is limited per address asked for and per caller", async () => {
    await ask({ email: "it@acme.com" });

    expect(mockPublicMessageRateLimit.assertMaySend).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: PublicMessageKind.EnterpriseLicensePageLink,
      }),
    );
    expect(mockPublicMessageRateLimit.forEmail).toHaveBeenCalledWith(
      expect.objectContaining({}),
    );
    expect(String(mockPublicMessageRateLimit.forEmail.mock.calls[0]?.[0])).toBe(
      "it@acme.com",
    );
  });

  test("over the limit: refused, told when to try again, and nothing is sent", async () => {
    const limited: TooManyRequestsException = new TooManyRequestsException(
      "Too many license page links asked for this email address in the last hour. Please use the link in the latest email, or try again later.",
    );
    mockPublicMessageRateLimit.assertMaySend.mockRejectedValue(limited);

    const result: CallResult = await ask({ email: "it@acme.com" });

    expect(errorOf(result)).toBe(limited);
    expect(mockPublicMessageRateLimit.setRetryAfterFor).toHaveBeenCalledWith(
      expect.anything(),
      limited,
    );
    expect(mockMailService.sendMail).not.toHaveBeenCalled();
  });

  test("refuses what is not one email address", async () => {
    for (const email of [
      undefined,
      "",
      "not an address",
      ["it@acme.com"],
      42,
    ]) {
      const result: CallResult = await ask({ email });

      expect({
        email,
        refused: errorOf(result) instanceof BadDataException,
      }).toEqual({
        email,
        refused: true,
      });
    }

    expect(mockMailService.sendMail).not.toHaveBeenCalled();
  });

  test("a self-hosted installation, which issues no licenses, sends nothing", async () => {
    setTestBillingEnabled(false);

    const result: CallResult = await ask({ email: "it@acme.com" });

    expect(errorOf(result)).toBeInstanceOf(BadDataException);
    expect(mockMailService.sendMail).not.toHaveBeenCalled();
  });

  test("a contact of two licenses gets a link to each", async () => {
    const second: EnterpriseLicense = makeLicense({
      _id: "5b2f0c2d-5e6b-4c7d-8e9f-a0b1c2d3e4f6",
      companyName: "Acme Labs",
    });
    mockEnterpriseLicenseService.findBy.mockImplementation(
      async (...args: Array<unknown>): Promise<unknown> => {
        const query: Record<string, unknown> = (
          args[0] as { query: Record<string, unknown> }
        ).query;

        return query["email"] ? [license, second] : [second];
      },
    );

    await ask({ email: "buyer@acme.com" });

    expect(
      fakeAccessLinks.rows.map((row: StoredRow): string => {
        return String(row["enterpriseLicenseId"]);
      }),
    ).toEqual([LICENSE_ID, "5b2f0c2d-5e6b-4c7d-8e9f-a0b1c2d3e4f6"]);
    expect(mockMailService.sendMail).toHaveBeenCalledTimes(2);
  });
});
