import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import NetworkCheckTargets, {
  EXPO_PUSH_API_URL,
  LETS_ENCRYPT_ACME_URL,
  NetworkCheckSettings,
} from "../../../../Server/Utils/Network/NetworkCheckTargets";
import { PushNotificationRelayUrl } from "../../../../Server/EnvironmentConfig";

/*
 * A self-hosted server, which checks in (INSTANCE_CHECK_IN_URL): not
 * whatever config.env says of billing, which Common Test's test-setup.sh
 * turns on, and on OneUptime's cloud nothing checks in.
 */
jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    __esModule: true,
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});
import { INSTANCE_CHECK_IN_URL } from "../../../../Server/Utils/InstanceCheckIn";
import UserPushService from "../../../../Server/Services/UserPushService";
import UserPush from "../../../../Models/DatabaseModels/UserPush";
import ServerChannelSetup from "../../../../Server/Utils/ServerSending/ServerChannelSetup";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import GlobalConfigService from "../../../../Server/Services/GlobalConfigService";
import LlmProviderService from "../../../../Server/Services/LlmProviderService";
import AcmeCertificate from "../../../../Models/DatabaseModels/AcmeCertificate";
import GlobalConfig, {
  EmailServerType,
} from "../../../../Models/DatabaseModels/GlobalConfig";
import LlmProvider from "../../../../Models/DatabaseModels/LlmProvider";
import Hostname from "../../../../Types/API/Hostname";
import MailTransportType from "../../../../Types/Email/MailTransportType";
import MailgunRegion from "../../../../Types/Email/MailgunRegion";
import SMTPAuthenticationType from "../../../../Types/Email/SMTPAuthenticationType";
import {
  NetworkCheckService,
  NetworkCheckTarget,
} from "../../../../Types/InstallationHealth/NetworkCheck";
import LlmType from "../../../../Types/LLM/LlmType";
import Port from "../../../../Types/Port";
import { CallAndSmsProvider } from "../../../../Types/CallAndSMS/CallAndSmsProvider";

/*
 * THE HOSTS THE NETWORK CHECK ASKS ABOUT: THOSE OF A FEATURE THAT IS SET
 * UP, AND NO OTHERS (#12778).
 *
 * A network that rightly blocks a host no feature uses must read as
 * nothing wrong, so each host comes from a setting: the mail server or
 * provider email is sent through, Twilio or the gateway SMS and calls go
 * through, the chat apps, Let's Encrypt while certificates are ordered,
 * the update check unless it is off, the server's LLM providers, the
 * license server, the daily check-in unless it is off, and Expo or the push
 * relay while a phone is registered for pushes (#12982).
 */

const NOTHING_SET_UP: NetworkCheckSettings = {
  email: null,
  callAndSmsGatewayUrl: null,
  isTwilioSetUp: false,
  isWhatsAppSetUp: false,
  isTelegramSetUp: false,
  isSlackSetUp: false,
  microsoftTeamsOrigins: [],
  ordersCertificates: false,
  updateCheckUrl: null,
  llmBaseUrls: [],
  licenseServerUrl: null,
};

const https: (
  service: NetworkCheckService,
  host: string,
  port?: number,
) => NetworkCheckTarget = (
  service: NetworkCheckService,
  host: string,
  port: number = 443,
): NetworkCheckTarget => {
  return { service, host, port, isTls: true, usesProxy: true };
};

const hostsOf: (settings: Partial<NetworkCheckSettings>) => Array<string> = (
  settings: Partial<NetworkCheckSettings>,
): Array<string> => {
  return NetworkCheckTargets.build({ ...NOTHING_SET_UP, ...settings }).map(
    (target: NetworkCheckTarget): string => {
      return `${target.service} ${target.host}:${target.port}`;
    },
  );
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("only what is set up is checked", () => {
  test("with nothing set up, there is nothing to check", () => {
    expect(NetworkCheckTargets.build(NOTHING_SET_UP)).toEqual([]);
  });

  test("SMS and calls through Twilio check Twilio's API", () => {
    expect(
      NetworkCheckTargets.build({ ...NOTHING_SET_UP, isTwilioSetUp: true }),
    ).toEqual([https(NetworkCheckService.SmsAndCalls, "api.twilio.com")]);
  });

  test("a gateway that carries SMS and calls is checked in Twilio's place", () => {
    expect(
      hostsOf({
        isTwilioSetUp: true,
        callAndSmsGatewayUrl: "https://sms-gateway.corp.example:8443/send",
      }),
    ).toEqual(["sms-and-calls sms-gateway.corp.example:8443"]);
  });

  test("the chat apps, Let's Encrypt, the update check, LLM providers and the license server", () => {
    expect(
      hostsOf({
        isWhatsAppSetUp: true,
        isTelegramSetUp: true,
        isSlackSetUp: true,
        microsoftTeamsOrigins: [
          "https://login.microsoftonline.com",
          "https://graph.microsoft.com",
        ],
        ordersCertificates: true,
        updateCheckUrl:
          "https://api.github.com/repos/OneUptime/oneuptime/releases/latest",
        llmBaseUrls: ["https://api.openai.com/v1", "http://ollama:11434"],
        licenseServerUrl: "https://oneuptime.com",
      }),
    ).toEqual([
      "whatsapp graph.facebook.com:443",
      "telegram api.telegram.org:443",
      "slack slack.com:443",
      "microsoft-teams login.microsoftonline.com:443",
      "microsoft-teams graph.microsoft.com:443",
      "certificates acme-v02.api.letsencrypt.org:443",
      "updates api.github.com:443",
      "ai api.openai.com:443",
      "ai ollama:11434",
      "license oneuptime.com:443",
    ]);
    expect(new URL(LETS_ENCRYPT_ACME_URL).hostname).toBe(
      "acme-v02.api.letsencrypt.org",
    );
  });

  test("the daily check-in with oneuptime.com, and where pushes to the mobile app go (#12982)", () => {
    expect(
      hostsOf({
        checkInUrl: INSTANCE_CHECK_IN_URL,
        pushUrl: PushNotificationRelayUrl,
      }),
    ).toEqual(["check-in oneuptime.com:443", "push oneuptime.com:443"]);
    expect(hostsOf({ pushUrl: EXPO_PUSH_API_URL })).toEqual([
      "push exp.host:443",
    ]);
    // Turned off, or no phone registered: neither is asked about.
    expect(hostsOf({ checkInUrl: null, pushUrl: null })).toEqual([]);
  });

  test("an LLM provider's host is checked once, however many use it", () => {
    expect(
      hostsOf({
        llmBaseUrls: [
          "https://api.openai.com/v1",
          "https://api.openai.com/v1/",
        ],
      }),
    ).toEqual(["ai api.openai.com:443"]);
  });
});

describe("email, as MailService sends it", () => {
  test.each([
    [EmailServerType.Sendgrid, {}, "api.sendgrid.com"],
    [EmailServerType.Postmark, {}, "api.postmarkapp.com"],
    [EmailServerType.Resend, {}, "api.resend.com"],
    [EmailServerType.Mailgun, {}, "api.mailgun.net"],
    [
      EmailServerType.Mailgun,
      { mailgunRegion: MailgunRegion.EU },
      "api.eu.mailgun.net",
    ],
    [
      EmailServerType.AmazonSES,
      { amazonSesRegion: "eu-west-1" },
      "email.eu-west-1.amazonaws.com",
    ],
    [
      EmailServerType.AmazonSES,
      { amazonSesRegion: "cn-north-1" },
      "email.cn-north-1.amazonaws.com.cn",
    ],
  ])(
    "%s %p sends through %s",
    (
      emailServerType: EmailServerType,
      settings: Partial<GlobalConfig>,
      host: string,
    ) => {
      expect(
        NetworkCheckTargets.getEmailTargets({
          emailServerType: emailServerType,
          ...settings,
        }),
      ).toEqual([https(NetworkCheckService.Email, host)]);
    },
  );

  test("Amazon SES with a Region that is not one checks nothing", () => {
    expect(
      NetworkCheckTargets.getEmailTargets({
        emailServerType: EmailServerType.AmazonSES,
        amazonSesRegion: "evil.example.com/",
      }),
    ).toEqual([]);
  });

  test("Custom SMTP connects to its server directly, never through the proxy", () => {
    expect(
      NetworkCheckTargets.getEmailTargets({
        emailServerType: EmailServerType.CustomSMTP,
        smtpHost: Hostname.fromString("smtp.corp.example"),
        smtpPort: new Port(587),
        isSMTPSecure: false,
      }),
    ).toEqual([
      {
        service: NetworkCheckService.Email,
        host: "smtp.corp.example",
        port: 587,
        isTls: false,
        usesProxy: false,
      },
    ]);
  });

  test("SMTPS speaks TLS from the start, and is shaken hands with", () => {
    expect(
      NetworkCheckTargets.getEmailTargets({
        smtpHost: Hostname.fromString("smtp.corp.example"),
        smtpPort: new Port(465),
        isSMTPSecure: true,
      }),
    ).toEqual([
      {
        service: NetworkCheckService.Email,
        host: "smtp.corp.example",
        port: 465,
        isTls: true,
        usesProxy: false,
      },
    ]);
  });

  test("SMTP with OAuth checks its token URL too", () => {
    expect(
      NetworkCheckTargets.getEmailTargets({
        smtpHost: Hostname.fromString("smtp.office365.com"),
        smtpPort: new Port(587),
        smtpAuthType: SMTPAuthenticationType.OAuth,
        smtpTokenUrl:
          "https://login.microsoftonline.com/tenant/oauth2/v2.0/token",
      }).map((target: NetworkCheckTarget | null): string => {
        return `${target?.host}:${target?.port}`;
      }),
    ).toEqual(["smtp.office365.com:587", "login.microsoftonline.com:443"]);
  });

  test("Microsoft Graph checks Graph and its token URL, and no mail server", () => {
    expect(
      NetworkCheckTargets.getEmailTargets({
        smtpTransportType: MailTransportType.MicrosoftGraph,
        smtpHost: Hostname.fromString("smtp.office365.com"),
        smtpTokenUrl:
          "https://login.microsoftonline.com/tenant/oauth2/v2.0/token",
      }),
    ).toEqual([
      https(NetworkCheckService.Email, "graph.microsoft.com"),
      https(NetworkCheckService.Email, "login.microsoftonline.com"),
    ]);
  });
});

describe("the settings, read", () => {
  test("SMS through Twilio, the server's LLM providers and the update check; nothing that is not set up", async () => {
    jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockResolvedValue(new GlobalConfig());
    jest
      .spyOn(ServerChannelSetup, "getEmailSetUpProblem")
      .mockReturnValue("Email is not set up.");
    jest
      .spyOn(ServerChannelSetup, "getTwilioSetUpProblem")
      .mockReturnValue(null);
    jest
      .spyOn(ServerChannelSetup, "getExtendedSetUpProblem")
      .mockReturnValue("Telegram bot token is not configured.");
    jest
      .spyOn(AcmeCertificateService, "findOneBy")
      .mockResolvedValue(null as unknown as AcmeCertificate);

    const openAi: LlmProvider = new LlmProvider();
    openAi.llmType = LlmType.OpenAI;
    const ollama: LlmProvider = new LlmProvider();
    ollama.llmType = LlmType.Ollama;
    ollama.baseUrl = "http://ollama:11434";
    const blank: LlmProvider = new LlmProvider();
    blank.llmType = LlmType.OpenAICompatible;

    const findLlms: Mock<() => Promise<Array<LlmProvider>>> = jest.fn(
      async (): Promise<Array<LlmProvider>> => {
        return [openAi, ollama, blank];
      },
    );
    jest
      .spyOn(LlmProviderService, "findBy")
      .mockImplementation(findLlms as never);
    jest
      .spyOn(UserPushService, "findOneBy")
      .mockResolvedValue(null as unknown as UserPush);

    const settings: NetworkCheckSettings = await NetworkCheckTargets.read();

    expect(findLlms).toHaveBeenCalledWith(
      expect.objectContaining({ query: { isGlobalLlm: true } }),
    );
    expect(settings).toEqual({
      email: null,
      callAndSmsGatewayUrl: null,
      isTwilioSetUp: true,
      isWhatsAppSetUp: false,
      isTelegramSetUp: false,
      isSlackSetUp: false,
      microsoftTeamsOrigins: [],
      ordersCertificates: false,
      updateCheckUrl:
        "https://api.github.com/repos/OneUptime/oneuptime/releases/latest",
      llmBaseUrls: ["https://api.openai.com/v1", "http://ollama:11434"],
      licenseServerUrl: null,
      // The check-in is on unless DISABLE_INSTANCE_CHECK_IN turns it off.
      checkInUrl: INSTANCE_CHECK_IN_URL,
      // No phone registered for pushes.
      pushUrl: null,
    });
  });

  test("a gateway carries SMS and calls; a kept Let's Encrypt certificate means orders", async () => {
    const config: GlobalConfig = new GlobalConfig();
    config.callAndSmsProvider = CallAndSmsProvider.Gateway;
    config.callAndSmsGatewayUrl = "https://sms-gateway.corp.example/send";

    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue(config);
    jest
      .spyOn(ServerChannelSetup, "getEmailSetUpProblem")
      .mockReturnValue(null);
    jest
      .spyOn(AcmeCertificateService, "findOneBy")
      .mockResolvedValue(new AcmeCertificate());
    jest.spyOn(LlmProviderService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(UserPushService, "findOneBy")
      .mockResolvedValue(null as unknown as UserPush);

    const settings: NetworkCheckSettings = await NetworkCheckTargets.read();

    expect(settings.callAndSmsGatewayUrl).toBe(
      "https://sms-gateway.corp.example/send",
    );
    expect(settings.ordersCertificates).toBe(true);
    // Email is set up: the settings it is sent with.
    expect(settings.email).not.toBeNull();
  });

  test("a phone or tablet registered for pushes: they go through the push relay without EXPO_ACCESS_TOKEN; devices that cannot be read ask nothing", async () => {
    jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockResolvedValue(new GlobalConfig());
    jest
      .spyOn(AcmeCertificateService, "findOneBy")
      .mockResolvedValue(null as unknown as AcmeCertificate);
    jest.spyOn(LlmProviderService, "findBy").mockResolvedValue([]);

    const findDevice: Mock<() => Promise<UserPush | null>> = jest.fn(
      async (): Promise<UserPush | null> => {
        return new UserPush();
      },
    );
    jest
      .spyOn(UserPushService, "findOneBy")
      .mockImplementation(findDevice as never);

    expect((await NetworkCheckTargets.read()).pushUrl).toBe(
      PushNotificationRelayUrl,
    );
    // Phones and tablets that still receive pushes, never a browser.
    expect(findDevice).toHaveBeenCalledWith(
      expect.objectContaining({
        query: expect.objectContaining({ isVerified: true }),
      }),
    );

    findDevice.mockRejectedValue(new Error("relation does not exist"));

    expect((await NetworkCheckTargets.read()).pushUrl).toBeNull();
  });
});
