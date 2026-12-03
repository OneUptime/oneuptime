import LicenseClient, {
  LICENSE_SERVER_REQUEST_TIMEOUT_MS,
} from "../../../Server/License/LicenseClient";
import { reportUserCount } from "../../../Server/License/Jobs/ReportUserCount";
import licenseProvider from "../../../Server/License/LicenseProvider";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import UserService from "Common/Server/Services/UserService";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import API from "Common/Utils/API";
import { setTestBillingEnabled } from "Common/Tests/Server/Enterprise/TestBillingFlag";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("App/FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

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

describe("Enterprise license server HTTP timeout (#12031)", () => {
  let postSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    setTestBillingEnabled(false);

    const config: GlobalConfig = Object.assign(new GlobalConfig(), {
      instanceId: ObjectID.generate(),
      enterpriseLicenseKey: "test-key",
    });

    jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockResolvedValue(config as never);
    jest
      .spyOn(GlobalConfigService, "updateOneById")
      .mockResolvedValue(1 as never);
    jest.spyOn(UserService, "findBy").mockResolvedValue([] as never);
    jest.spyOn(licenseProvider, "refresh").mockResolvedValue(undefined as never);

    postSpy = jest.spyOn(API, "post").mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          companyName: "Acme",
          expiresAt: new Date(Date.now() + 86_400_000).toISOString(),
          licenseKey: "test-key",
        },
        {},
      ) as never,
    );
  });

  afterEach(() => {
    setTestBillingEnabled(false);
    jest.restoreAllMocks();
  });

  test("LicenseClient passes explicit 15s timeout to license server", async () => {
    expect(LICENSE_SERVER_REQUEST_TIMEOUT_MS).toBe(15_000);

    await LicenseClient.validateWithLicenseServer({
      licenseKey: "test-key",
      mode: "activate",
    }).catch((): void => {
      /*
       * Response payload signature validation is exercised in LicenseClientAPI.test.ts;
       * this test verifies the outbound HTTP timeout option passed to API.post.
       */
    });

    expect(postSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({
          timeout: LICENSE_SERVER_REQUEST_TIMEOUT_MS,
          sameServerRedirectsOnly: true,
        }),
      }),
    );
  });

  test("ReportUserCount passes explicit 15s timeout to license server", async () => {
    await reportUserCount();

    expect(postSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({
          timeout: LICENSE_SERVER_REQUEST_TIMEOUT_MS,
          sameServerRedirectsOnly: true,
        }),
      }),
    );
  });
});
