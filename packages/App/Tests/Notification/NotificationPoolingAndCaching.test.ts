import GlobalConfig, {
  EmailServerType,
} from "Common/Models/DatabaseModels/GlobalConfig";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import DataSourceEgressGuard from "Common/Server/Utils/DataSource/EgressGuard";
import Hostname from "Common/Types/API/Hostname";
import URL from "Common/Types/API/URL";
import Email from "Common/Types/Email";
import EmailServer from "Common/Types/Email/EmailServer";
import OAuthProviderType from "Common/Types/Email/OAuthProviderType";
import SMTPAuthenticationType from "Common/Types/Email/SMTPAuthenticationType";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import Port from "Common/Types/Port";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import nodemailer from "nodemailer";
import os from "os";
import path from "path";
import type Twilio from "twilio";
import {
  getEmailServerType,
  getGlobalSMTPConfig,
  getTwilioConfig,
  invalidateGlobalConfigCache,
} from "../../FeatureSet/Notification/Config";
import { TransporterPool } from "../../FeatureSet/Notification/Services/MailService";
import SMTPOAuthService from "../../FeatureSet/Notification/Services/SMTPOAuthService";
import TwilioHttpClient from "../../FeatureSet/Notification/Utils/TwilioHttpClient";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    EXTERNAL_FAULT: {},
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

function makeProjectServer(
  idSuffix: string,
  overrides: Partial<EmailServer> = {},
): EmailServer {
  return {
    id: new ObjectID(`11749000-0000-4000-8000-0000000000${idSuffix}`),
    host: new Hostname(`smtp-${idSuffix}.example.com`),
    port: new Port(587),
    username: `user-${idSuffix}`,
    password: `pass-${idSuffix}`,
    fromEmail: new Email(`sender-${idSuffix}@example.com`),
    fromName: "OneUptime",
    secure: true,
    authType: SMTPAuthenticationType.UsernamePassword,
    ...overrides,
  };
}

describe("Notification pooling and caching (#11749)", () => {
  const originalCacheTtl: string | undefined =
    process.env["NOTIFICATION_GLOBAL_CONFIG_CACHE_TTL_MS"];
  const originalMaxPools: string | undefined =
    process.env["SMTP_MAX_TRANSPORTER_POOLS"];
  const originalCaBundle: string | undefined = process.env["TWILIO_CA_BUNDLE"];

  beforeEach(() => {
    invalidateGlobalConfigCache();
    TwilioHttpClient.destroyPooledClientsAndAgents();
  });

  afterEach(async () => {
    invalidateGlobalConfigCache();
    await TransporterPool.cleanup();
    TwilioHttpClient.destroyPooledClientsAndAgents();

    if (originalCacheTtl === undefined) {
      delete process.env["NOTIFICATION_GLOBAL_CONFIG_CACHE_TTL_MS"];
    } else {
      process.env["NOTIFICATION_GLOBAL_CONFIG_CACHE_TTL_MS"] = originalCacheTtl;
    }

    if (originalMaxPools === undefined) {
      delete process.env["SMTP_MAX_TRANSPORTER_POOLS"];
    } else {
      process.env["SMTP_MAX_TRANSPORTER_POOLS"] = originalMaxPools;
    }

    if (originalCaBundle === undefined) {
      delete process.env["TWILIO_CA_BUNDLE"];
    } else {
      process.env["TWILIO_CA_BUNDLE"] = originalCaBundle;
    }

    jest.restoreAllMocks();
  });

  test("Notification/Config caches GlobalConfig across getters and coalesces concurrent reads", async () => {
    process.env["NOTIFICATION_GLOBAL_CONFIG_CACHE_TTL_MS"] = "60000";

    const row: GlobalConfig = Object.assign(new GlobalConfig(), {
      emailServerType: EmailServerType.CustomSMTP,
      smtpHost: new Hostname("smtp.cached.example.com"),
      smtpPort: new Port(587),
      smtpUsername: "user",
      smtpPassword: "secret",
      isSMTPSecure: true,
      smtpFromEmail: new Email("alerts@example.com"),
      smtpFromName: "OneUptime",
      twilioAccountSID: "AC11111111111111111111111111111111",
      twilioAuthToken: "token-123",
      twilioPrimaryPhoneNumber: new Phone("+14155550100"),
    });

    const findSpy: jest.SpiedFunction<typeof GlobalConfigService.findOneBy> =
      jest
        .spyOn(GlobalConfigService, "findOneBy")
        .mockImplementation(async (): Promise<GlobalConfig> => {
          return row;
        });

    // Fire 3 different getters concurrently on cold cache: only 1 DB query executes.
    const [serverType, smtpConfig, twilioConfig] = await Promise.all([
      getEmailServerType(),
      getGlobalSMTPConfig(),
      getTwilioConfig(),
    ]);

    expect(serverType).toBe(EmailServerType.CustomSMTP);
    expect(smtpConfig?.host?.toString()).toBe("smtp.cached.example.com");
    expect(twilioConfig?.accountSid).toBe("AC11111111111111111111111111111111");
    expect(findSpy).toHaveBeenCalledTimes(1);

    // Subsequent reads inside TTL reuse cache without hitting Postgres.
    await getEmailServerType();
    await getGlobalSMTPConfig();
    expect(findSpy).toHaveBeenCalledTimes(1);

    // Explicit invalidation triggers a fresh DB query.
    invalidateGlobalConfigCache();
    await getEmailServerType();
    expect(findSpy).toHaveBeenCalledTimes(2);
  });

  test("TransporterPool caches DNS egress checks on pool hits, bounds pools with LRU eviction, and pools/closes OAuth transporters", async () => {
    process.env["SMTP_MAX_TRANSPORTER_POOLS"] = "2";

    const guardSpy: jest.SpiedFunction<
      typeof DataSourceEgressGuard.assertHostnameAllowed
    > = jest
      .spyOn(DataSourceEgressGuard, "assertHostnameAllowed")
      .mockResolvedValue([{ address: "93.184.216.34", family: 4 }]);

    const closeSpies: Array<jest.Mock> = [];
    jest.spyOn(nodemailer, "createTransport").mockImplementation(() => {
      const close: jest.Mock = jest.fn();
      closeSpies.push(close);
      return {
        sendMail: jest.fn(),
        close: close,
      } as never;
    });

    const serverA: EmailServer = makeProjectServer("01");
    const serverB: EmailServer = makeProjectServer("02");
    const serverC: EmailServer = makeProjectServer("03");

    // Repeated pooled hits reuse cached DNS validation (only 1 lookup for 5 gets).
    const tA1: unknown = await TransporterPool.getTransporter(serverA, {});
    for (let i: number = 0; i < 4; i++) {
      expect(await TransporterPool.getTransporter(serverA, {})).toBe(tA1);
    }
    expect(guardSpy).toHaveBeenCalledTimes(1);

    // Fill to max=2 (A, B), touch A so B is LRU, then add C -> B is evicted and closed.
    await TransporterPool.getTransporter(serverB, {});
    await TransporterPool.getTransporter(serverA, {});
    await TransporterPool.getTransporter(serverC, {});

    expect(TransporterPool.getPoolSize()).toBe(2);
    expect(closeSpies[1]).toHaveBeenCalledTimes(1);
    expect(closeSpies[0]).not.toHaveBeenCalled();

    // OAuth transporters are pooled per token and closed when the token rotates.
    const tokenSpy: jest.SpiedFunction<typeof SMTPOAuthService.getAccessToken> =
      jest
        .spyOn(SMTPOAuthService, "getAccessToken")
        .mockResolvedValue("token-v1");

    const oauthServer: EmailServer = makeProjectServer("04", {
      authType: SMTPAuthenticationType.OAuth,
      password: undefined,
      clientId: "client-id",
      clientSecret: "client-secret",
      tokenUrl: URL.fromString("https://login.example.com/token"),
      scope: "https://outlook.office365.com/.default",
      oauthProviderType: OAuthProviderType.ClientCredentials,
    });

    const oauthT1: unknown = await TransporterPool.getTransporter(
      oauthServer,
      {},
    );
    const oauthT2: unknown = await TransporterPool.getTransporter(
      oauthServer,
      {},
    );
    expect(oauthT2).toBe(oauthT1);

    const oauthV1Close: jest.Mock = closeSpies[closeSpies.length - 1]!;
    tokenSpy.mockResolvedValue("token-v2");

    const oauthT3: unknown = await TransporterPool.getTransporter(
      oauthServer,
      {},
    );
    expect(oauthT3).not.toBe(oauthT1);
    expect(oauthV1Close).toHaveBeenCalledTimes(1);
  });

  test("TwilioHttpClient caches TWILIO_CA_BUNDLE reads once per path and pools clients per credentials", () => {
    const tmpDir: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "twilio-ca-test-"),
    );
    const caPath: string = path.join(tmpDir, "ca.pem");
    fs.writeFileSync(
      caPath,
      "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----\n",
    );

    try {
      process.env["TWILIO_CA_BUNDLE"] = caPath;
      const readSpy: jest.SpiedFunction<typeof fs.readFileSync> = jest.spyOn(
        fs,
        "readFileSync",
      );

      TwilioHttpClient.create();
      TwilioHttpClient.create();
      TwilioHttpClient.create();

      expect(readSpy).toHaveBeenCalledTimes(1);

      let createdCount: number = 0;
      const createClient: () => Twilio.Twilio = (): Twilio.Twilio => {
        createdCount++;
        return { id: createdCount } as unknown as Twilio.Twilio;
      };

      const first: Twilio.Twilio = TwilioHttpClient.getOrCreateClient({
        accountSid: "AC123",
        authToken: "secret-1",
        createClient,
      });
      const second: Twilio.Twilio = TwilioHttpClient.getOrCreateClient({
        accountSid: "AC123",
        authToken: "secret-1",
        createClient,
      });
      const different: Twilio.Twilio = TwilioHttpClient.getOrCreateClient({
        accountSid: "AC123",
        authToken: "secret-2",
        createClient,
      });

      expect(second).toBe(first);
      expect(different).not.toBe(first);
      expect(createdCount).toBe(2);
      expect(TwilioHttpClient.getPooledClientCount()).toBe(2);
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });
});
