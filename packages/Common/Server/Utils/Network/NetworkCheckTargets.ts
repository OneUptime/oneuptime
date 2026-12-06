import {
  DisableInstanceCheckIn,
  DisableUpdateCheck,
  EnterpriseLicenseServerUrl,
  ExpoAccessToken,
  IsBillingEnabled,
  IsEnterpriseEdition,
  LatestReleaseCheckUrl,
  MicrosoftTeamsAppClientId,
  ProvisionSsl,
  PushNotificationRelayUrl,
  SlackAppClientId,
} from "../../EnvironmentConfig";
import AcmeCertificateService from "../../Services/AcmeCertificateService";
import GlobalConfigService from "../../Services/GlobalConfigService";
import LlmProviderService from "../../Services/LlmProviderService";
import UserPushService from "../../Services/UserPushService";
import { INSTANCE_CHECK_IN_URL } from "../InstanceCheckIn";
import logger from "../Logger";
import toServerEmailSettings from "../ServerEmailSettings";
import ServerChannelSetup, {
  SERVER_CHANNEL_SETUP_SELECT,
} from "../ServerSending/ServerChannelSetup";
import { ServerExtendedSendingChannel } from "../../../Types/ServerSending/ServerSendingStatus";
import MicrosoftTeamsHosts from "../Workspace/MicrosoftTeams/MicrosoftTeamsHosts";
import AcmeCertificate from "../../../Models/DatabaseModels/AcmeCertificate";
import GlobalConfig, {
  EmailServerType,
} from "../../../Models/DatabaseModels/GlobalConfig";
import LlmProvider from "../../../Models/DatabaseModels/LlmProvider";
import UserPush from "../../../Models/DatabaseModels/UserPush";
import Includes from "../../../Types/BaseDatabase/Includes";
import CallAndSmsProviders from "../../../Types/CallAndSMS/CallAndSmsProvider";
import { isAwsRegion } from "../../../Types/Cloud/AwsRegionCode";
import MailTransportType from "../../../Types/Email/MailTransportType";
import {
  getMailgunApiBaseUrl,
  toMailgunRegion,
} from "../../../Types/Email/MailgunRegion";
import { ServerEmailSettings } from "../../../Types/Email/ServerEmailEnvironment";
import SMTPAuthenticationType from "../../../Types/Email/SMTPAuthenticationType";
import NetworkCheckUtil, {
  NetworkCheckService,
  NetworkCheckTarget,
} from "../../../Types/InstallationHealth/NetworkCheck";
import LlmType from "../../../Types/LLM/LlmType";
import ObjectID from "../../../Types/ObjectID";
import { EXPO_PUSH_DEVICE_TYPES } from "../../../Types/PushNotification/ExpoPushDeviceType";
import LlmProviderEndpoint from "../../../Utils/LLM/LlmProviderEndpoint";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";

/*
 * THE HOSTS THE NETWORK CHECK ASKS ABOUT (#12778): THE ONES THIS SERVER'S
 * SETTINGS USE, AND NO OTHERS.
 *
 * Only a feature that is set up is checked: email once it would be sent
 * (ServerChannelSetup), SMS and calls through the gateway or Twilio, the
 * WhatsApp and Telegram channels, the Slack and Microsoft Teams apps, Let's
 * Encrypt while OneUptime orders certificates, the update check unless it
 * is turned off, the server's own LLM providers, the license server of a
 * licensed Enterprise Edition, the daily check-in with oneuptime.com unless
 * it is turned off, and - while a phone or tablet is registered for pushes -
 * Expo or the push relay (#12982). A host nothing uses is never asked
 * about, so a network that rightly blocks it reads as nothing wrong.
 *
 * `build` is the rule, from the settings as `read` gathers them.
 */

// What the targets are built from: the server's settings, read.
export interface NetworkCheckSettings {
  // The email settings the senders send with, when email is set up.
  email: ServerEmailSettings | null;
  // The SMS and call gateway's URL, when it carries them.
  callAndSmsGatewayUrl: string | null;
  // SMS or calls go out through the server's Twilio account.
  isTwilioSetUp: boolean;
  isWhatsAppSetUp: boolean;
  isTelegramSetUp: boolean;
  isSlackSetUp: boolean;
  // Microsoft Entra ID's sign-in origin and Microsoft Graph's, with the Teams app set up.
  microsoftTeamsOrigins: Array<string>;
  // OneUptime orders certificates from Let's Encrypt.
  ordersCertificates: boolean;
  // Where the update check asks, unless it is turned off.
  updateCheckUrl: string | null;
  // The base URLs of the server's own LLM providers.
  llmBaseUrls: Array<string>;
  // The license server, for a licensed Enterprise Edition.
  licenseServerUrl: string | null;
  // Where the daily check-in goes, unless it is turned off (#12982).
  checkInUrl?: string | null | undefined;
  /*
   * Where pushes to the mobile app go - Expo with EXPO_ACCESS_TOKEN, else
   * the push relay - while a phone or tablet is registered for them
   * (#12982).
   */
  pushUrl?: string | null | undefined;
}

// The ACME directory OneUptime orders certificates from (Greenlock: acme.directory.letsencrypt.production).
export const LETS_ENCRYPT_ACME_URL: string =
  "https://acme-v02.api.letsencrypt.org/directory";

// Each provider's API, as its sender writes it (Notification/Services/MailProviders).
export const SENDGRID_API_URL: string = "https://api.sendgrid.com";
export const POSTMARK_API_URL: string = "https://api.postmarkapp.com";
export const RESEND_API_URL: string = "https://api.resend.com";
export const MICROSOFT_GRAPH_MAIL_URL: string = "https://graph.microsoft.com";
export const TWILIO_API_URL: string = "https://api.twilio.com";
export const WHATSAPP_API_URL: string = "https://graph.facebook.com";
export const TELEGRAM_API_URL: string = "https://api.telegram.org";
export const SLACK_API_URL: string = "https://slack.com";
// Expo's push API, which pushes to the mobile app go to with EXPO_ACCESS_TOKEN.
export const EXPO_PUSH_API_URL: string = "https://exp.host";

// An LLM provider's base URL when it sets none (LLMService, LlmProviderEndpoint).
export const LLM_DEFAULT_BASE_URLS: Readonly<Partial<Record<LlmType, string>>> =
  {
    [LlmType.OpenAI]: "https://api.openai.com/v1",
    [LlmType.Groq]: "https://api.groq.com/openai/v1",
    [LlmType.Mistral]: "https://api.mistral.ai/v1",
    [LlmType.Anthropic]: LlmProviderEndpoint.ANTHROPIC_DEFAULT_BASE_URL,
  };

// At most this many of the server's own LLM providers are read.
const MAX_LLM_PROVIDERS: number = 10;

// The SMTP port the senders use when none is set, and SMTPS's.
const SMTP_SUBMISSION_PORT: number = 587;

const text: (value: unknown) => string = (value: unknown): string => {
  if (value === null || value === undefined) {
    return "";
  }

  // A Hostname reads as its name, a Port as its number.
  if (typeof value === "object" && "hostname" in value) {
    return String((value as { hostname: unknown }).hostname || "").trim();
  }

  return String(value).trim();
};

export default class NetworkCheckTargets {
  // The hosts the settings use, each once.
  public static build(
    settings: NetworkCheckSettings,
  ): Array<NetworkCheckTarget> {
    const targets: Array<NetworkCheckTarget | null> = [
      ...NetworkCheckTargets.getEmailTargets(settings.email),
    ];

    if (settings.callAndSmsGatewayUrl) {
      targets.push(
        NetworkCheckUtil.getTargetOfUrl(
          NetworkCheckService.SmsAndCalls,
          settings.callAndSmsGatewayUrl,
        ),
      );
    } else if (settings.isTwilioSetUp) {
      targets.push(
        NetworkCheckUtil.getTargetOfUrl(
          NetworkCheckService.SmsAndCalls,
          TWILIO_API_URL,
        ),
      );
    }

    if (settings.isWhatsAppSetUp) {
      targets.push(
        NetworkCheckUtil.getTargetOfUrl(
          NetworkCheckService.WhatsApp,
          WHATSAPP_API_URL,
        ),
      );
    }

    if (settings.isTelegramSetUp) {
      targets.push(
        NetworkCheckUtil.getTargetOfUrl(
          NetworkCheckService.Telegram,
          TELEGRAM_API_URL,
        ),
      );
    }

    if (settings.isSlackSetUp) {
      targets.push(
        NetworkCheckUtil.getTargetOfUrl(
          NetworkCheckService.Slack,
          SLACK_API_URL,
        ),
      );
    }

    for (const origin of settings.microsoftTeamsOrigins) {
      targets.push(
        NetworkCheckUtil.getTargetOfUrl(
          NetworkCheckService.MicrosoftTeams,
          origin,
        ),
      );
    }

    if (settings.ordersCertificates) {
      targets.push(
        NetworkCheckUtil.getTargetOfUrl(
          NetworkCheckService.Certificates,
          LETS_ENCRYPT_ACME_URL,
        ),
      );
    }

    targets.push(
      NetworkCheckUtil.getTargetOfUrl(
        NetworkCheckService.Updates,
        settings.updateCheckUrl,
      ),
    );

    for (const baseUrl of settings.llmBaseUrls) {
      targets.push(
        NetworkCheckUtil.getTargetOfUrl(NetworkCheckService.Ai, baseUrl),
      );
    }

    targets.push(
      NetworkCheckUtil.getTargetOfUrl(
        NetworkCheckService.License,
        settings.licenseServerUrl,
      ),
    );

    targets.push(
      NetworkCheckUtil.getTargetOfUrl(
        NetworkCheckService.CheckIn,
        settings.checkInUrl,
      ),
    );

    targets.push(
      NetworkCheckUtil.getTargetOfUrl(
        NetworkCheckService.Push,
        settings.pushUrl,
      ),
    );

    return NetworkCheckUtil.withoutRepeats(
      targets.filter((target: NetworkCheckTarget | null): boolean => {
        return Boolean(target);
      }) as Array<NetworkCheckTarget>,
    );
  }

  /*
   * Where an email goes, as MailService sends it: the Custom SMTP server
   * (directly, never through the proxy) or Microsoft Graph, or the
   * provider's API.
   */
  public static getEmailTargets(
    email: ServerEmailSettings | null,
  ): Array<NetworkCheckTarget | null> {
    if (!email) {
      return [];
    }

    switch (email.emailServerType) {
      case EmailServerType.Sendgrid:
        return [
          NetworkCheckUtil.getTargetOfUrl(
            NetworkCheckService.Email,
            SENDGRID_API_URL,
          ),
        ];
      case EmailServerType.AmazonSES: {
        const region: string = text(email.amazonSesRegion).toLowerCase();

        return isAwsRegion(region)
          ? [
              NetworkCheckUtil.getTargetOfUrl(
                NetworkCheckService.Email,
                `https://email.${region}.${region.startsWith("cn-") ? "amazonaws.com.cn" : "amazonaws.com"}`,
              ),
            ]
          : [];
      }
      case EmailServerType.Mailgun:
        return [
          NetworkCheckUtil.getTargetOfUrl(
            NetworkCheckService.Email,
            getMailgunApiBaseUrl(toMailgunRegion(email.mailgunRegion)),
          ),
        ];
      case EmailServerType.Postmark:
        return [
          NetworkCheckUtil.getTargetOfUrl(
            NetworkCheckService.Email,
            POSTMARK_API_URL,
          ),
        ];
      case EmailServerType.Resend:
        return [
          NetworkCheckUtil.getTargetOfUrl(
            NetworkCheckService.Email,
            RESEND_API_URL,
          ),
        ];
      default:
        break;
    }

    // Custom SMTP: a mail server, or Microsoft Graph, with an OAuth token URL.
    const targets: Array<NetworkCheckTarget | null> = [];
    const isGraph: boolean =
      email.smtpTransportType === MailTransportType.MicrosoftGraph;

    if (isGraph) {
      targets.push(
        NetworkCheckUtil.getTargetOfUrl(
          NetworkCheckService.Email,
          MICROSOFT_GRAPH_MAIL_URL,
        ),
      );
    } else {
      const host: string = text(email.smtpHost).replace(/^\[|\]$/g, "");
      const port: number = Number(text(email.smtpPort)) || SMTP_SUBMISSION_PORT;

      if (host && Number.isInteger(port) && port > 0 && port < 65536) {
        targets.push({
          service: NetworkCheckService.Email,
          host: host,
          port: port,
          // SMTPS speaks TLS from the start; STARTTLS only once connected.
          isTls: email.isSMTPSecure === true,
          usesProxy: false,
        });
      }
    }

    if (isGraph || email.smtpAuthType === SMTPAuthenticationType.OAuth) {
      targets.push(
        NetworkCheckUtil.getTargetOfUrl(
          NetworkCheckService.Email,
          text(email.smtpTokenUrl),
        ),
      );
    }

    return targets;
  }

  // The server's settings, as the targets are built from them.
  public static async read(): Promise<NetworkCheckSettings> {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        ...SERVER_CHANNEL_SETUP_SELECT,
        metaWhatsAppAccessToken: true,
        metaWhatsAppPhoneNumberId: true,
        telegramBotToken: true,
        enterpriseLicenseKey: true,
      },
      props: {
        isRoot: true,
      },
    });

    const isEmailSetUp: boolean =
      ServerChannelSetup.getEmailSetUpProblem(config) === null;
    const gateway: { url: string } | null = config
      ? CallAndSmsProviders.getGateway(config)
      : null;

    return {
      email: isEmailSetUp ? toServerEmailSettings(config) : null,
      callAndSmsGatewayUrl: gateway ? gateway.url : null,
      isTwilioSetUp:
        ServerChannelSetup.getTwilioSetUpProblem(
          config,
          TwilioMessageKind.SMS,
        ) === null ||
        ServerChannelSetup.getTwilioSetUpProblem(
          config,
          TwilioMessageKind.Call,
        ) === null,
      isWhatsAppSetUp:
        ServerChannelSetup.getExtendedSetUpProblem(
          ServerExtendedSendingChannel.WhatsApp,
          config,
        ) === null,
      isTelegramSetUp:
        ServerChannelSetup.getExtendedSetUpProblem(
          ServerExtendedSendingChannel.Telegram,
          config,
        ) === null,
      isSlackSetUp: Boolean(SlackAppClientId),
      microsoftTeamsOrigins: NetworkCheckTargets.getMicrosoftTeamsOrigins(),
      ordersCertificates:
        ProvisionSsl || (await NetworkCheckTargets.hasAcmeCertificates()),
      updateCheckUrl: DisableUpdateCheck
        ? null
        : LatestReleaseCheckUrl.toString(),
      llmBaseUrls: await NetworkCheckTargets.readLlmBaseUrls(),
      licenseServerUrl:
        IsEnterpriseEdition && text(config?.enterpriseLicenseKey)
          ? EnterpriseLicenseServerUrl.toString()
          : null,
      // As the Workers' check-in job decides: never on OneUptime's cloud.
      checkInUrl:
        IsBillingEnabled || DisableInstanceCheckIn
          ? null
          : INSTANCE_CHECK_IN_URL,
      pushUrl: await NetworkCheckTargets.readPushUrl(),
    };
  }

  /*
   * Where pushes to the mobile app go, as PushNotificationService sends
   * them - to Expo with EXPO_ACCESS_TOKEN, else through the push relay -
   * while a phone or tablet is registered for them; none when none is, or
   * when the devices could not be read.
   */
  private static async readPushUrl(): Promise<string | null> {
    try {
      const device: UserPush | null = await UserPushService.findOneBy({
        query: {
          deviceType: new Includes([...EXPO_PUSH_DEVICE_TYPES]),
          isVerified: true,
        },
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!device) {
        return null;
      }
    } catch (err) {
      logger.debug(
        "Network check: the phones registered for pushes could not be read.",
      );
      logger.debug(err);

      return null;
    }

    return ExpoAccessToken ? EXPO_PUSH_API_URL : PushNotificationRelayUrl;
  }

  /*
   * Microsoft Teams' sign-in and Graph origins, with the Teams app set up,
   * in the cloud MICROSOFT_TEAMS_CLOUD names; none when it names no cloud
   * (the bot check says so).
   */
  private static getMicrosoftTeamsOrigins(): Array<string> {
    if (!MicrosoftTeamsAppClientId) {
      return [];
    }

    try {
      return [
        MicrosoftTeamsHosts.getSignInOrigin(),
        MicrosoftTeamsHosts.getGraphOrigin(),
      ];
    } catch {
      return [];
    }
  }

  // Whether OneUptime keeps a certificate it ordered from Let's Encrypt.
  private static async hasAcmeCertificates(): Promise<boolean> {
    const certificate: AcmeCertificate | null =
      await AcmeCertificateService.findOneBy({
        query: {},
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      });

    return Boolean(certificate);
  }

  // The base URLs of the server's own LLM providers.
  private static async readLlmBaseUrls(): Promise<Array<string>> {
    const providers: Array<LlmProvider> = await LlmProviderService.findBy({
      query: {
        isGlobalLlm: true,
      },
      select: {
        llmType: true,
        baseUrl: true,
      },
      limit: MAX_LLM_PROVIDERS,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    return providers
      .map((provider: LlmProvider): string => {
        return (
          text(provider.baseUrl) ||
          (provider.llmType ? LLM_DEFAULT_BASE_URLS[provider.llmType] : "") ||
          ""
        );
      })
      .filter((url: string): boolean => {
        return Boolean(url);
      });
  }
}
