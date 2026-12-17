import ProjectCallSMSConfig from "../../../Models/DatabaseModels/ProjectCallSMSConfig";
import ProjectCallSMSConfigService from "../../../Server/Services/ProjectCallSMSConfigService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { CallAndSmsProviderType } from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import dns from "dns";
import type { SpyInstance } from "jest-mock";

type BeforeCreateHarness = {
  onBeforeCreate: (
    createBy: CreateBy<ProjectCallSMSConfig>,
  ) => Promise<unknown>;
};

type LookupSpy = SpyInstance<
  (
    hostname: string,
    options: { all: true },
  ) => Promise<Array<{ address: string; family: number }>>
>;

describe("ProjectCallSMSConfigService - SSRF validation on create", () => {
  let prevAllow: string | undefined;
  let prevAllowlist: string | undefined;
  let lookupSpy: LookupSpy;
  let countBySpy: SpyInstance<typeof ProjectCallSMSConfigService.countBy>;

  beforeEach(() => {
    prevAllow = process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    prevAllowlist = process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    delete process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];

    lookupSpy = jest.spyOn(dns.promises, "lookup") as unknown as LookupSpy;
    lookupSpy.mockResolvedValue([{ address: "93.184.216.34", family: 4 }]);

    countBySpy = jest.spyOn(ProjectCallSMSConfigService, "countBy");
    countBySpy.mockResolvedValue(new PositiveNumber(1));
  });

  afterEach(() => {
    jest.restoreAllMocks();
    if (prevAllow === undefined) {
      delete process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"];
    } else {
      process.env["ALLOW_PRIVATE_NETWORK_WEBHOOKS"] = prevAllow;
    }
    if (prevAllowlist === undefined) {
      delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    } else {
      process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = prevAllowlist;
    }
  });

  function callBeforeCreate(
    data: Partial<ProjectCallSMSConfig>,
  ): Promise<unknown> {
    const model: ProjectCallSMSConfig = new ProjectCallSMSConfig();
    Object.assign(model, {
      projectId: new ObjectID("3c000000-0000-4000-8000-000000000001"),
      name: "Test Provider",
      ...data,
    });
    const service: BeforeCreateHarness =
      ProjectCallSMSConfigService as unknown as BeforeCreateHarness;
    return service.onBeforeCreate({
      data: model,
      props: { isRoot: true },
    });
  }

  test.each([
    ["169.254.169.254", 80],
    ["127.0.0.1", 2775],
    ["10.123.4.19", 5432],
    ["34.118.224.1", 443],
    ["34.118.236.65", 4721],
    ["metadata.google.internal", 80],
    ["kubernetes.default.svc", 443],
  ])(
    "refuses SMPP config targeting %s:%d",
    async (host: string, port: number) => {
      await expect(
        callBeforeCreate({
          providerType: CallAndSmsProviderType.Smpp,
          providerConfig: {
            host,
            port,
            systemId: "probe",
          },
          providerSecrets: JSON.stringify({ password: "secret" }),
        }),
      ).rejects.toThrow(BadDataException);
    },
  );

  test.each([
    ["169.254.169.254", 80],
    ["127.0.0.1", 444],
    ["10.123.0.1", 10250],
    ["34.118.224.1", 443],
    ["metadata.google.internal", 443],
    ["kubernetes.default.svc", 443],
  ])(
    "refuses SNPP config targeting %s:%d",
    async (host: string, port: number) => {
      await expect(
        callBeforeCreate({
          providerType: CallAndSmsProviderType.Snpp,
          providerConfig: {
            host,
            port,
            loginId: "probe",
          },
          providerSecrets: JSON.stringify({}),
        }),
      ).rejects.toThrow(BadDataException);
    },
  );

  test("refuses HTTP Template config targeting single-label K8s service oneuptime-nginx", async () => {
    lookupSpy.mockResolvedValue([{ address: "34.118.237.221", family: 4 }]);

    await expect(
      callBeforeCreate({
        providerType: CallAndSmsProviderType.HttpTemplate,
        providerConfig: {
          url: "http://oneuptime-nginx/",
          method: "GET",
          preset: "custom",
        },
        providerSecrets: JSON.stringify({}),
      }),
    ).rejects.toThrow(BadDataException);
  });

  test("allows public SMPP and SNPP hosts", async () => {
    await expect(
      callBeforeCreate({
        providerType: CallAndSmsProviderType.Smpp,
        providerConfig: {
          host: "smpp.carrier.example",
          port: 2775,
          systemId: "oneuptime",
        },
        providerSecrets: JSON.stringify({ password: "secret" }),
      }),
    ).resolves.toBeDefined();

    await expect(
      callBeforeCreate({
        providerType: CallAndSmsProviderType.Snpp,
        providerConfig: {
          host: "pager.carrier.example",
          port: 444,
        },
        providerSecrets: JSON.stringify({}),
      }),
    ).resolves.toBeDefined();
  });
});
