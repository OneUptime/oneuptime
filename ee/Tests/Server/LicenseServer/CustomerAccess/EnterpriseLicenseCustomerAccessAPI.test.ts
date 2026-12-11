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
  updateOneById: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  findOneById: jest.fn<AsyncMockFunction>(),
  updateOneById: jest.fn<AsyncMockFunction>(),
};
const mockMailService: {
  sendMail: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  sendMail: jest.fn<AsyncMockFunction>(),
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
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendJsonObjectResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/EnterpriseLicenseService", () => {
  return { __esModule: true, default: mockEnterpriseLicenseService };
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
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import { NextFunction, OneUptimeRequest } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";
import { setTestBillingEnabled } from "Common/Tests/Server/Enterprise/TestBillingFlag";
import { mockRouter } from "Common/Tests/Server/API/Helpers";
import OneUptimeDate from "Common/Types/Date";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import BadDataException from "Common/Types/Exception/BadDataException";
import Exception from "Common/Types/Exception/Exception";
import { isErrorSentence } from "Common/Types/Exception/ErrorMessageRule";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import EnterpriseLicenseCustomerAccessAPI, {
  REVOKE_PAGE_LINKS_ROUTE,
  SEND_LICENSE_EMAIL_ROUTE,
  LICENSE_NOT_FOUND_MESSAGE,
} from "../../../../Server/LicenseServer/CustomerAccess/EnterpriseLicenseCustomerAccessAPI";
import LicensePageLinks, {
  LicensePageLink,
} from "../../../../Server/LicenseServer/CustomerAccess/LicensePageLinks";
import { collectLoggedText } from "../LicenseServerTestKit";
import {
  fakeActivities,
  resetFakeStores,
  setStoreTime,
} from "./CustomerAccessTestKit";

/*
 * WHAT A MASTER ADMIN CAN DO FOR A LICENSE'S CUSTOMER (#13779): send the
 * license email again, now, and revoke every link to the license page.
 */

type MockedFn = ReturnType<typeof jest.fn>;

const sendJsonObjectResponseMock: MockedFn =
  Response.sendJsonObjectResponse as unknown as MockedFn;

const NOW: Date = new Date("2026-09-02T12:00:00.000Z");
const LICENSE_ID: string = "4a1f0c2d-5e6b-4c7d-8e9f-a0b1c2d3e4f5";
const EXPIRES_AT: Date = new Date("2027-09-01T00:00:00.000Z");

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
    licenseKey: "acme-license-key-0123456789",
    expiresAt: EXPIRES_AT,
    userLimit: 100,
    ...(overrides || {}),
  });
};

interface CallResult {
  next: MockedFn;
}

const call: (route: string, licenseId?: string) => Promise<CallResult> = async (
  route: string,
  licenseId: string = LICENSE_ID,
): Promise<CallResult> => {
  const next: MockedFn = jest.fn();

  await mockRouter.match("post", route).handlerFunction(
    {
      params: { enterpriseLicenseId: licenseId },
      body: {},
    } as unknown as OneUptimeRequest,
    {} as never,
    next as unknown as NextFunction,
  );

  return { next };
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

new EnterpriseLicenseCustomerAccessAPI();

beforeEach(() => {
  jest.clearAllMocks();
  resetFakeStores();
  setStoreTime(NOW);
  setTestBillingEnabled(true);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

  license = makeLicense();
  mockEnterpriseLicenseService.findOneById.mockImplementation(
    async (): Promise<unknown> => {
      return license;
    },
  );
  mockEnterpriseLicenseService.updateOneById.mockResolvedValue(undefined);
  mockMailService.sendMail.mockResolvedValue({
    isSuccess: (): boolean => {
      return true;
    },
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

afterAll(() => {
  setTestBillingEnabled(false);
});

describe("who may use them", () => {
  test("master admins only, checked before anything else", () => {
    for (const route of [SEND_LICENSE_EMAIL_ROUTE, REVOKE_PAGE_LINKS_ROUTE]) {
      expect(mockRouter.match("post", route).middlewares).toEqual([
        MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      ]);
    }
  });

  test("a license that is not one is not found", async () => {
    for (const licenseId of [
      "not-a-uuid",
      "",
      "00000000-0000-4000-8000-00000000ffff",
    ]) {
      if (licenseId.startsWith("00000000")) {
        license = null;
      }

      const error: Exception = errorOf(
        await call(SEND_LICENSE_EMAIL_ROUTE, licenseId),
      );

      expect({ licenseId, message: error.message }).toEqual({
        licenseId,
        message: LICENSE_NOT_FOUND_MESSAGE,
      });
    }

    expect(mockMailService.sendMail).not.toHaveBeenCalled();
    // Said as a sentence: what happened, and where to look (Docs/ux/README.md#errors).
    expect(isErrorSentence(LICENSE_NOT_FOUND_MESSAGE)).toBe(true);
  });

  test("a self-hosted installation, which issues no licenses, does nothing", async () => {
    setTestBillingEnabled(false);

    for (const route of [SEND_LICENSE_EMAIL_ROUTE, REVOKE_PAGE_LINKS_ROUTE]) {
      expect(errorOf(await call(route))).toBeInstanceOf(BadDataException);
    }
  });
});

describe("sending the license email", () => {
  test("goes now, to each contact with a link of their own, and says how it went", async () => {
    const result: CallResult = await call(SEND_LICENSE_EMAIL_ROUTE);

    expect(result.next).not.toHaveBeenCalled();
    expect(answer()).toEqual({
      deliveryStatus: EnterpriseLicenseEmailDelivery.Sent,
      recipients: ["buyer@acme.com", "it@acme.com"],
    });
    expect(
      mockMailService.sendMail.mock.calls.map((args: Array<unknown>) => {
        const mail: {
          toEmail: { toString: () => string };
          templateType: EmailTemplateType;
        } = args[0] as never;

        return [mail.toEmail.toString(), mail.templateType];
      }),
    ).toEqual([
      ["buyer@acme.com", EmailTemplateType.EnterpriseLicenseReady],
      ["it@acme.com", EmailTemplateType.EnterpriseLicenseReady],
    ]);
  });

  test("is recorded, and the license no longer waits for its automatic one", async () => {
    await call(SEND_LICENSE_EMAIL_ROUTE);

    expect(fakeActivities.rows).toHaveLength(1);
    expect(fakeActivities.rows[0]).toMatchObject({
      activityType: EnterpriseLicenseActivityType.LicenseEmail,
      deliveryStatus: EnterpriseLicenseEmailDelivery.Sent,
    });
    expect(fakeActivities.rows[0]!["dedupKey"]).toBeUndefined();
    expect(mockEnterpriseLicenseService.updateOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        id: new ObjectID(LICENSE_ID),
        data: {
          isLicenseEmailPending: false,
          customerNotifiedExpiresAt: EXPIRES_AT,
        },
      }),
    );
  });

  test("each press sends it again: a person asked", async () => {
    await call(SEND_LICENSE_EMAIL_ROUTE);
    await call(SEND_LICENSE_EMAIL_ROUTE);

    expect(mockMailService.sendMail).toHaveBeenCalledTimes(4);
    expect(fakeActivities.rows).toHaveLength(2);
  });

  test("a license with no contacts says what to do, and sends nothing", async () => {
    license = makeLicense({ email: undefined, otherContactEmails: undefined });

    const error: Exception = errorOf(await call(SEND_LICENSE_EMAIL_ROUTE));

    expect(error).toBeInstanceOf(BadDataException);
    expect(error.message).toBe(
      "This license has no contacts to email. Add the customer's email address to the license first.",
    );
    expect(fakeActivities.rows).toEqual([]);
  });

  test("one nobody got is answered as failed, and the license still waits", async () => {
    mockMailService.sendMail.mockResolvedValue({
      isSuccess: (): boolean => {
        return false;
      },
    });

    await call(SEND_LICENSE_EMAIL_ROUTE);

    expect(answer()["deliveryStatus"]).toBe(
      EnterpriseLicenseEmailDelivery.Failed,
    );
    expect(mockEnterpriseLicenseService.updateOneById).not.toHaveBeenCalled();
  });

  test("one only some got is answered as partly sent", async () => {
    mockMailService.sendMail
      .mockResolvedValueOnce({
        isSuccess: (): boolean => {
          return false;
        },
      })
      .mockResolvedValueOnce({
        isSuccess: (): boolean => {
          return true;
        },
      });

    await call(SEND_LICENSE_EMAIL_ROUTE);

    expect(answer()["deliveryStatus"]).toBe(
      EnterpriseLicenseEmailDelivery.PartlySent,
    );
  });
});

describe("revoking the page's links", () => {
  test("stops every link of the license that works, answers how many, and logs no token", async () => {
    const links: Array<LicensePageLink> = [];

    for (const email of ["buyer@acme.com", "it@acme.com"]) {
      links.push(
        await LicensePageLinks.create({
          licenseId: new ObjectID(LICENSE_ID),
          email,
          now: NOW,
        }),
      );
    }

    const result: CallResult = await call(REVOKE_PAGE_LINKS_ROUTE);

    expect(result.next).not.toHaveBeenCalled();
    expect(answer()).toEqual({ revokedCount: 2 });

    for (const link of links) {
      expect(
        await LicensePageLinks.open({ token: link.token, now: NOW }),
      ).toBeNull();
    }

    const logged: string = collectLoggedText([logger.info as never]);

    expect(logged).toContain("2 license page link(s)");

    for (const link of links) {
      expect(logged).not.toContain(link.token);
    }
  });

  test("with no link out, answers none", async () => {
    await call(REVOKE_PAGE_LINKS_ROUTE);

    expect(answer()).toEqual({ revokedCount: 0 });
  });
});
