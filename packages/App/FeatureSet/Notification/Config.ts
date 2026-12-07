import TwilioConfig from "Common/Types/CallAndSMS/TwilioConfig";
import URL from "Common/Types/API/URL";
import Email from "Common/Types/Email";
import EmailServer from "Common/Types/Email/EmailServer";
import AmazonSesAuthenticationType, {
  toAmazonSesAuthenticationType,
} from "Common/Types/Email/AmazonSesAuthenticationType";
import MailTransportType from "Common/Types/Email/MailTransportType";
import { isMailgunDomain } from "Common/Types/Email/MailgunDomain";
import { toMailgunRegion } from "Common/Types/Email/MailgunRegion";
import { isAwsRegion } from "Common/Types/Cloud/AwsRegionCode";
import OAuthProviderType from "Common/Types/Email/OAuthProviderType";
import SMTPAuthenticationType from "Common/Types/Email/SMTPAuthenticationType";
import BadDataException from "Common/Types/Exception/BadDataException";
import DatabaseNotConnectedException from "Common/Types/Exception/DatabaseNotConnectedException";
import ObjectID from "Common/Types/ObjectID";
import { AdminDashboardClientURL } from "Common/Server/EnvironmentConfig";
import { parseNumberEnvVar } from "Common/Server/Utils/EnvParse";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import ProductBrandingText from "Common/Server/Utils/ProductBrandingText";
import GlobalConfig, {
  EmailServerType,
} from "Common/Models/DatabaseModels/GlobalConfig";
import TwilioPhoneNumbers from "Common/Types/CallAndSMS/TwilioPhoneNumbers";
import {
  GLOBAL_TWILIO_CONFIG_SELECT,
  GLOBAL_CALL_AND_SMS_GATEWAY_SELECT,
  GLOBAL_SMS_AND_CALL_PROVIDER_SELECT,
} from "Common/Server/Utils/TwilioConfigSelect";
import { toServerTwilioConfig } from "Common/Server/Utils/ServerTwilioConfig";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import { CallAndSmsGateway } from "Common/Types/CallAndSMS/CallAndSmsProvider";
import CallAndSmsProviderResolver from "Common/Types/CallAndSMS/CallAndSmsProviderResolver";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { getServerChannelEnvironmentReading } from "Common/Server/Utils/ServerCallAndSmsSettings";
import { ServerChannelProviderEnvReading } from "Common/Types/CallAndSMS/ServerCallAndSmsEnvironment";
import CallAndSmsGatewayConfig from "Common/Server/Utils/CallAndSmsGatewayConfig";
import Select from "Common/Server/Types/Database/Select";
import {
  getServerEmailEnvironment,
  getServerEmailEnvironmentProblem,
} from "Common/Server/Utils/ServerEmailSettings";
import ServerEmailEnvironment, {
  ServerEmailEnvironmentReading,
  ServerEmailSettings,
} from "Common/Types/Email/ServerEmailEnvironment";
import NotificationGlobalConfigCacheGeneration, {
  NOTIFICATION_GLOBAL_CONFIG_SELECT,
} from "Common/Server/Utils/Notification/NotificationGlobalConfigCacheGeneration";

type GetGlobalSMTPConfig = () => Promise<EmailServer | null>;

interface ServerEmailSettingsRead {
  // The settings an email is sent with, or null when there are none.
  settings: ServerEmailSettings | null;
  /*
   * What is wrong with the GLOBAL_EMAIL_ environment variables, by their
   * names: nothing is sent while it is set.
   */
  problem: string | null;
}

const DEFAULT_GLOBAL_CONFIG_CACHE_TTL_MS: number = 60 * 1000;

interface GlobalConfigCacheEntry {
  value: GlobalConfig | null;
  expiresAt: number;
  generation: string;
}

let cachedGlobalConfig: GlobalConfigCacheEntry | null = null;
let inflightGlobalConfigRead: Promise<GlobalConfig | null> | null = null;
let inflightGlobalConfigGeneration: string | null = null;
let localCacheEpoch: number = 0;

function getGlobalConfigCacheTtlMs(): number {
  const configured: string | undefined =
    process.env["NOTIFICATION_GLOBAL_CONFIG_CACHE_TTL_MS"];

  if (configured !== undefined && configured.trim() !== "") {
    const parsed: number = Number.parseInt(configured, 10);

    if (Number.isFinite(parsed) && parsed >= 0) {
      return parsed;
    }
  }

  /*
   * Under NODE_ENV=test many suites mutate mocked GlobalConfigService rows
   * between calls without clearing this cache; default to 0ms in tests unless
   * explicitly enabled via NOTIFICATION_GLOBAL_CONFIG_CACHE_TTL_MS.
   */
  if (process.env["NODE_ENV"] === "test") {
    return 0;
  }

  return DEFAULT_GLOBAL_CONFIG_CACHE_TTL_MS;
}

export function invalidateGlobalConfigCache(): void {
  localCacheEpoch++;
  cachedGlobalConfig = null;
  inflightGlobalConfigRead = null;
  inflightGlobalConfigGeneration = null;
}

/*
 * Drop the cached row immediately whenever GlobalConfigService updates
 * notification settings in this process (cross-replica updates are observed
 * via NotificationGlobalConfigCacheGeneration.get() on read).
 */
NotificationGlobalConfigCacheGeneration.onLocalInvalidate(
  invalidateGlobalConfigCache,
);

async function readGlobalConfigRow(
  select: Select<GlobalConfig>,
): Promise<GlobalConfig | null> {
  const ttlMs: number = getGlobalConfigCacheTtlMs();

  if (ttlMs <= 0) {
    return await GlobalConfigService.findOneBy({
      query: {
        _id: ObjectID.getZeroObjectID().toString(),
      },
      props: {
        isRoot: true,
      },
      select: select,
    });
  }

  const generation: string =
    await NotificationGlobalConfigCacheGeneration.get();
  const now: number = Date.now();

  if (
    cachedGlobalConfig &&
    now < cachedGlobalConfig.expiresAt &&
    cachedGlobalConfig.generation === generation
  ) {
    return cachedGlobalConfig.value;
  }

  if (
    inflightGlobalConfigRead &&
    inflightGlobalConfigGeneration === generation
  ) {
    return await inflightGlobalConfigRead;
  }

  const readEpoch: number = localCacheEpoch;
  const readPromise: Promise<GlobalConfig | null> =
    GlobalConfigService.findOneBy({
      query: {
        _id: ObjectID.getZeroObjectID().toString(),
      },
      props: {
        isRoot: true,
      },
      select: NOTIFICATION_GLOBAL_CONFIG_SELECT,
    }).then((row: GlobalConfig | null): GlobalConfig | null => {
      if (readEpoch === localCacheEpoch) {
        cachedGlobalConfig = {
          value: row,
          expiresAt: Date.now() + ttlMs,
          generation: generation,
        };
      }
      return row;
    });

  inflightGlobalConfigRead = readPromise;
  inflightGlobalConfigGeneration = generation;

  try {
    return await readPromise;
  } finally {
    if (inflightGlobalConfigRead === readPromise) {
      inflightGlobalConfigRead = null;
      inflightGlobalConfigGeneration = null;
    }
  }
}

/*
 * The server's email settings, as every getter below reads them: those the
 * GLOBAL_EMAIL_ environment variables set (#7738) - read again on every
 * call, whatever the saved row holds, and none at all while something is
 * wrong with them - or else the saved row's columns in select.
 */
const readServerEmailSettings: (
  select: Select<GlobalConfig>,
) => Promise<ServerEmailSettingsRead> = async (
  select: Select<GlobalConfig>,
): Promise<ServerEmailSettingsRead> => {
  const environment: ServerEmailEnvironmentReading =
    getServerEmailEnvironment();

  if (environment.isSet) {
    return {
      settings: ServerEmailEnvironment.isUsable(environment)
        ? environment.settings
        : null,
      problem: getServerEmailEnvironmentProblem(environment),
    };
  }

  const globalConfig: GlobalConfig | null = await readGlobalConfigRow(select);

  return { settings: globalConfig, problem: null };
};

export const DEFAULT_META_WHATSAPP_API_VERSION: string = "v23.0";

/*
 * What the server's own mail service signs its bounces, spam complaints and
 * deliveries with (#12950, EmailEvents), as Settings > Emails saved it:
 * each null while nothing is saved, and that mail service's events are
 * refused. Always the saved row's: the GLOBAL_EMAIL_ environment variables
 * set none of these.
 */
export interface EmailEventSecrets {
  sendgridVerificationKey: string | null;
  mailgunSigningKey: string | null;
  postmarkUsername: string | null;
  postmarkPassword: string | null;
  resendSigningSecret: string | null;
  amazonSesTopicArns: string | null;
}

const readSecret: (value: string | null | undefined) => string | null = (
  value: string | null | undefined,
): string | null => {
  const text: string = typeof value === "string" ? value.trim() : "";

  return text ? text : null;
};

export const getEmailEventSecrets: () => Promise<EmailEventSecrets> =
  async (): Promise<EmailEventSecrets> => {
    const row: GlobalConfig | null = await readGlobalConfigRow({
      sendgridEventWebhookVerificationKey: true,
      mailgunWebhookSigningKey: true,
      postmarkWebhookUsername: true,
      postmarkWebhookPassword: true,
      resendWebhookSigningSecret: true,
      amazonSesEventTopicArns: true,
    });

    return {
      sendgridVerificationKey: readSecret(
        row?.sendgridEventWebhookVerificationKey,
      ),
      mailgunSigningKey: readSecret(row?.mailgunWebhookSigningKey),
      postmarkUsername: readSecret(row?.postmarkWebhookUsername),
      postmarkPassword: readSecret(row?.postmarkWebhookPassword),
      resendSigningSecret: readSecret(row?.resendWebhookSigningSecret),
      amazonSesTopicArns: readSecret(row?.amazonSesEventTopicArns),
    };
  };

export const getGlobalSMTPConfig: GetGlobalSMTPConfig =
  async (): Promise<EmailServer | null> => {
    const read: ServerEmailSettingsRead = await readServerEmailSettings({
      smtpFromEmail: true,
      smtpHost: true,
      smtpPort: true,
      smtpUsername: true,
      smtpPassword: true,
      isSMTPSecure: true,
      smtpFromName: true,
      smtpTransportType: true,
      smtpAuthType: true,
      smtpClientId: true,
      smtpClientSecret: true,
      smtpTokenUrl: true,
      smtpScope: true,
      smtpOAuthProviderType: true,
    });

    /*
     * Environment variables with something wrong (#7738): a setting left
     * blank, as below, so MailService writes what is wrong to the server's
     * log, by the variable's name, and tells everyone else email is not set
     * up (getEmailServerType reads such settings as Custom SMTP).
     */
    if (read.problem) {
      throw new BadDataException(read.problem);
    }

    const globalConfig: ServerEmailSettings | null = read.settings;

    if (!globalConfig) {
      throw new BadDataException("Global Config not found");
    }

    /*
     * The server's Custom SMTP settings send over SMTP or through Microsoft
     * Graph; anything else stored there is read as SMTP. The providers with
     * an HTTP API of their own are Email Server Types, each with settings of
     * its own (getGlobalEmailProviderServer).
     */
    const transportType: MailTransportType =
      globalConfig.smtpTransportType === MailTransportType.MicrosoftGraph
        ? MailTransportType.MicrosoftGraph
        : MailTransportType.SMTP;

    /*
     * "config not yet set" detection: for SMTP we look at the host, the
     * sender and the credentials; for Microsoft Graph we look at OAuth
     * credentials. If none of the relevant fields are populated, treat it as
     * "no global SMTP configured" rather than throwing — callers handle null
     * gracefully. A port alone is not set up: an installation's settings
     * were seeded with port 25 when SMTP_PORT was not set (#7458), and
     * ServerChannelSetup reads such a row as nothing set up too.
     */
    if (transportType === MailTransportType.MicrosoftGraph) {
      if (
        !globalConfig.smtpFromEmail &&
        !globalConfig.smtpClientId &&
        !globalConfig.smtpClientSecret &&
        !globalConfig.smtpTokenUrl
      ) {
        return null;
      }
    } else if (
      !globalConfig.smtpFromEmail &&
      !globalConfig.smtpHost &&
      !globalConfig.smtpUsername &&
      !globalConfig.smtpPassword &&
      !globalConfig.smtpFromName
    ) {
      return null;
    }

    /*
     * Microsoft Graph always uses OAuth (Client Credentials). For SMTP, the
     * user picks an auth type — default to UsernamePassword for back-compat.
     */
    const smtpAuthType: SMTPAuthenticationType =
      transportType === MailTransportType.MicrosoftGraph
        ? SMTPAuthenticationType.OAuth
        : (globalConfig.smtpAuthType as SMTPAuthenticationType) ||
          SMTPAuthenticationType.UsernamePassword;

    if (!globalConfig.smtpFromEmail) {
      throw new BadDataException(
        "Global SMTP From Email not found. Please set this in the Admin Dashboard: " +
          AdminDashboardClientURL.toString(),
      );
    }

    if (!globalConfig.smtpFromName) {
      throw new BadDataException(
        "SMTP From Name not found. Please set this in the Admin Dashboard: " +
          AdminDashboardClientURL.toString(),
      );
    }

    /*
     * Host/port are only required for SMTP transport. Microsoft Graph posts to
     * graph.microsoft.com and ignores host/port entirely.
     */
    if (transportType === MailTransportType.SMTP) {
      if (!globalConfig.smtpHost) {
        throw new BadDataException(
          "SMTP Host not found. Please set this in the Admin Dashboard: " +
            AdminDashboardClientURL.toString(),
        );
      }

      if (!globalConfig.smtpPort) {
        throw new BadDataException(
          "SMTP Port not found. Please set this in the Admin Dashboard: " +
            AdminDashboardClientURL.toString(),
        );
      }
    }

    // OAuth credentials are required for both Microsoft Graph and SMTP+OAuth.
    if (smtpAuthType === SMTPAuthenticationType.OAuth) {
      /*
       * Over SMTP, OAuth signs in as a mailbox: the user the XOAUTH2 sign-in
       * names, with either grant, which MailService.createOAuthTransporter
       * refuses every email without (#7833). Microsoft Graph sends as the
       * From Email, and needs none.
       */
      if (
        transportType === MailTransportType.SMTP &&
        !globalConfig.smtpUsername
      ) {
        throw new BadDataException(
          "SMTP Username not found. Please set this in the Admin Dashboard: " +
            AdminDashboardClientURL.toString(),
        );
      }

      if (!globalConfig.smtpClientId) {
        throw new BadDataException(
          "SMTP OAuth Client ID not found. Please set this in the Admin Dashboard: " +
            AdminDashboardClientURL.toString(),
        );
      }

      if (!globalConfig.smtpClientSecret) {
        throw new BadDataException(
          "SMTP OAuth Client Secret not found. Please set this in the Admin Dashboard: " +
            AdminDashboardClientURL.toString(),
        );
      }

      if (!globalConfig.smtpTokenUrl) {
        throw new BadDataException(
          "SMTP OAuth Token URL not found. Please set this in the Admin Dashboard: " +
            AdminDashboardClientURL.toString(),
        );
      }

      if (!globalConfig.smtpScope) {
        throw new BadDataException(
          "SMTP OAuth Scope not found. Please set this in the Admin Dashboard: " +
            AdminDashboardClientURL.toString(),
        );
      }
    }

    return {
      transportType: transportType,
      host: globalConfig.smtpHost || undefined,
      port: globalConfig.smtpPort || undefined,
      username: globalConfig.smtpUsername || undefined,
      password: globalConfig.smtpPassword || undefined,
      secure: globalConfig.isSMTPSecure || false,
      fromEmail: globalConfig.smtpFromEmail,
      // Without a name of its own, emails are from the product.
      fromName:
        globalConfig.smtpFromName || ProductBrandingText.getProductName(),
      authType: smtpAuthType,
      clientId: globalConfig.smtpClientId || undefined,
      clientSecret: globalConfig.smtpClientSecret || undefined,
      tokenUrl: globalConfig.smtpTokenUrl
        ? URL.fromString(globalConfig.smtpTokenUrl)
        : undefined,
      scope: globalConfig.smtpScope || undefined,
      oauthProviderType:
        (globalConfig.smtpOAuthProviderType as OAuthProviderType | undefined) ||
        undefined,
    };
  };

type GetGlobalEmailProviderServerFunction = (
  transportType: MailTransportType,
) => Promise<EmailServer>;

/*
 * The server's own settings for a provider with an HTTP API of its own -
 * Email Server Type Amazon SES, Mailgun, Postmark or Resend - as the
 * EmailServer MailService sends with: only that provider's key and sender.
 * A setting left blank (or not what the provider takes: an AWS Region, a
 * Mailgun domain) refuses the email with the field to fill in, stamped as
 * the operator's to fix.
 */
export const getGlobalEmailProviderServer: GetGlobalEmailProviderServerFunction =
  async (transportType: MailTransportType): Promise<EmailServer> => {
    const read: ServerEmailSettingsRead = await readServerEmailSettings({
      amazonSesAuthenticationType: true,
      amazonSesAccessKeyId: true,
      amazonSesSecretAccessKey: true,
      amazonSesRegion: true,
      amazonSesFromEmail: true,
      amazonSesFromName: true,
      mailgunApiKey: true,
      mailgunDomain: true,
      mailgunRegion: true,
      mailgunFromEmail: true,
      mailgunFromName: true,
      postmarkServerToken: true,
      postmarkFromEmail: true,
      postmarkFromName: true,
      resendApiKey: true,
      resendFromEmail: true,
      resendFromName: true,
    });

    // Environment variables with something wrong (#7738), by their names.
    if (read.problem) {
      throw new BadDataException(read.problem).asUserError();
    }

    const globalConfig: ServerEmailSettings | null = read.settings;

    if (!globalConfig) {
      throw new BadDataException("Global Config not found");
    }

    const notSet: (field: string) => BadDataException = (
      field: string,
    ): BadDataException => {
      return new BadDataException(
        `Email is configured to use ${transportType}, but its ${field} is not set. Please set it in the Admin Dashboard, under Settings > Emails: ` +
          AdminDashboardClientURL.toString(),
      ).asUserError();
    };

    const text: (value: string | undefined) => string = (
      value: string | undefined,
    ): string => {
      return value?.trim() || "";
    };

    const sender: (
      fromEmail: Email | undefined,
      fromName: string | undefined,
    ) => { fromEmail: Email; fromName: string } = (
      fromEmail: Email | undefined,
      fromName: string | undefined,
    ): { fromEmail: Email; fromName: string } => {
      if (!fromEmail || !fromEmail.toString().trim()) {
        throw notSet("From Email");
      }

      return {
        fromEmail: fromEmail,
        // Without a name of its own, emails are from the product.
        fromName: text(fromName) || ProductBrandingText.getProductName(),
      };
    };

    const base: Pick<EmailServer, "transportType" | "username" | "password"> = {
      transportType: transportType,
      username: undefined,
      password: undefined,
    };

    switch (transportType) {
      case MailTransportType.AmazonSES: {
        /*
         * Signed in as the server's own IAM role (#7000), nothing but the
         * Region is needed: the credentials are the role's, fetched when
         * the email goes (AwsDefaultCredentialChain).
         */
        const usesServerIamRole: boolean =
          toAmazonSesAuthenticationType(
            globalConfig.amazonSesAuthenticationType,
          ) === AmazonSesAuthenticationType.ServerIamRole;
        const accessKeyId: string = text(globalConfig.amazonSesAccessKeyId);
        const secretAccessKey: string = text(
          globalConfig.amazonSesSecretAccessKey,
        );
        const region: string = text(globalConfig.amazonSesRegion).toLowerCase();

        if (!usesServerIamRole && !accessKeyId) {
          throw notSet("Access Key ID");
        }

        if (!usesServerIamRole && !secretAccessKey) {
          throw notSet("Secret Access Key");
        }

        if (!region || !isAwsRegion(region)) {
          throw notSet("Region (an AWS Region code, such as us-east-1)");
        }

        return {
          ...base,
          ...sender(
            globalConfig.amazonSesFromEmail,
            globalConfig.amazonSesFromName,
          ),
          awsAuthenticationType: usesServerIamRole
            ? AmazonSesAuthenticationType.ServerIamRole
            : AmazonSesAuthenticationType.AccessKey,
          awsAccessKeyId: usesServerIamRole ? undefined : accessKeyId,
          awsSecretAccessKey: usesServerIamRole ? undefined : secretAccessKey,
          awsRegion: region,
        };
      }

      case MailTransportType.Mailgun: {
        const apiKey: string = text(globalConfig.mailgunApiKey);
        const domain: string = text(globalConfig.mailgunDomain).toLowerCase();

        if (!apiKey) {
          throw notSet("API Key");
        }

        if (!domain || !isMailgunDomain(domain)) {
          throw notSet("Domain (the sending domain, such as mg.example.com)");
        }

        return {
          ...base,
          ...sender(
            globalConfig.mailgunFromEmail,
            globalConfig.mailgunFromName,
          ),
          apiKey: apiKey,
          mailgunDomain: domain,
          mailgunRegion: toMailgunRegion(globalConfig.mailgunRegion),
        };
      }

      case MailTransportType.Postmark: {
        const serverToken: string = text(globalConfig.postmarkServerToken);

        if (!serverToken) {
          throw notSet("Server API Token");
        }

        return {
          ...base,
          ...sender(
            globalConfig.postmarkFromEmail,
            globalConfig.postmarkFromName,
          ),
          apiKey: serverToken,
        };
      }

      case MailTransportType.Resend: {
        const apiKey: string = text(globalConfig.resendApiKey);

        if (!apiKey) {
          throw notSet("API Key");
        }

        return {
          ...base,
          ...sender(globalConfig.resendFromEmail, globalConfig.resendFromName),
          apiKey: apiKey,
        };
      }

      default:
        throw new BadDataException(
          `${transportType} is not an email provider the server sends through with settings of its own.`,
        );
    }
  };

type GetEmailServerTypeFunction = () => Promise<EmailServerType>;

export const getEmailServerType: GetEmailServerTypeFunction =
  async (): Promise<EmailServerType> => {
    const read: ServerEmailSettingsRead = await readServerEmailSettings({
      emailServerType: true,
    });

    /*
     * Environment variables with something wrong (#7738) send nothing:
     * read as Custom SMTP, whose settings then refuse every email with
     * what is wrong, by the variable's name (getGlobalSMTPConfig) - in the
     * server's log, never in another type's words about the Admin
     * Dashboard.
     */
    if (read.problem || !read.settings) {
      return EmailServerType.CustomSMTP;
    }

    return read.settings.emailServerType || EmailServerType.CustomSMTP;
  };

export interface SendGridConfig {
  apiKey: string;
  fromName: string;
  fromEmail: Email;
}

type GetSendgridConfigFunction = () => Promise<SendGridConfig | null>;

export const getSendgridConfig: GetSendgridConfigFunction =
  async (): Promise<SendGridConfig | null> => {
    // No settings, or variables with something wrong (#7738): no SendGrid.
    const globalConfig: ServerEmailSettings | null = (
      await readServerEmailSettings({
        sendgridApiKey: true,
        sendgridFromEmail: true,
        sendgridFromName: true,
      })
    ).settings;

    if (!globalConfig) {
      return null;
    }

    if (
      globalConfig.sendgridApiKey &&
      globalConfig.sendgridFromEmail &&
      globalConfig.sendgridFromName
    ) {
      return {
        apiKey: globalConfig.sendgridApiKey,
        fromName: globalConfig.sendgridFromName,
        fromEmail: globalConfig.sendgridFromEmail,
      };
    }

    return null;
  };

type GetTwilioConfigFunction = (
  kind?: TwilioMessageKind | undefined,
) => Promise<TwilioConfig | null>;

/*
 * The OneUptime server's own Twilio account, or null while it is not set up
 * (ServerTwilioConfig) - and, given a kind of message, while it is not used
 * for that kind: an account used for SMS only makes no calls, and one used
 * for calls only sends no SMS (Types/CallAndSMS/TwilioConfigUse).
 */
export const getTwilioConfig: GetTwilioConfigFunction = async (
  kind?: TwilioMessageKind | undefined,
): Promise<TwilioConfig | null> => {
  // Its SMS numbers too: SMS go out from them when they are set.
  const globalConfig: GlobalConfig | null = await readGlobalConfigRow(
    GLOBAL_TWILIO_CONFIG_SELECT,
  );

  if (!globalConfig) {
    throw new BadDataException("Global Config not found");
  }

  // Its SMS numbers and what it is used for too: read whole.
  const twilioConfig: TwilioConfig | null = toServerTwilioConfig(globalConfig);

  if (!twilioConfig) {
    return null;
  }

  if (kind && !TwilioPhoneNumbers.canSend(twilioConfig, kind)) {
    return null;
  }

  return twilioConfig;
};

type GetCallAndSmsGatewayFunction = () => Promise<CallAndSmsGateway | null>;

/*
 * The installation's own gateway, when the server sends its SMS and calls
 * through one (Types/CallAndSMS/CallAndSmsProvider) - or null when it sends
 * them through Twilio. Asked wherever the server's own Twilio account would
 * be, and first: a server that sends through its gateway sends nothing
 * through Twilio. A read that fails throws, as getTwilioConfig's does, so
 * the message fails rather than going out through Twilio after all.
 */
export const getCallAndSmsGateway: GetCallAndSmsGatewayFunction =
  async (): Promise<CallAndSmsGateway | null> => {
    return await CallAndSmsGatewayConfig.getGateway();
  };

export const getGlobalChannelProviderConfig: (
  kind: TwilioMessageKind,
) => Promise<ResolvedCallAndSmsProviderConfig | null> = async (
  kind: TwilioMessageKind,
): Promise<ResolvedCallAndSmsProviderConfig | null> => {
  const envReading: ServerChannelProviderEnvReading =
    getServerChannelEnvironmentReading(kind);

  if (envReading.isSet) {
    if (envReading.problems.length > 0) {
      throw new BadDataException(envReading.problems[0]!).asUserError();
    }

    return envReading.resolved;
  }

  try {
    const globalConfig: GlobalConfig | null = await readGlobalConfigRow({
      ...GLOBAL_CALL_AND_SMS_GATEWAY_SELECT,
      ...GLOBAL_SMS_AND_CALL_PROVIDER_SELECT,
    });

    if (!globalConfig) {
      return null;
    }

    return CallAndSmsProviderResolver.resolveGlobalNonTwilioConfig(
      globalConfig,
      kind,
    );
  } catch (err: unknown) {
    if (err instanceof DatabaseNotConnectedException) {
      return null;
    }

    throw err;
  }
};

export const getGlobalSmsProviderConfig: () => Promise<ResolvedCallAndSmsProviderConfig | null> =
  async (): Promise<ResolvedCallAndSmsProviderConfig | null> => {
    return await getGlobalChannelProviderConfig(TwilioMessageKind.SMS);
  };

export const getGlobalCallProviderConfig: () => Promise<ResolvedCallAndSmsProviderConfig | null> =
  async (): Promise<ResolvedCallAndSmsProviderConfig | null> => {
    return await getGlobalChannelProviderConfig(TwilioMessageKind.Call);
  };

export const SMSDefaultCostInCents: number = parseNumberEnvVar(
  "SMS_DEFAULT_COST_IN_CENTS",
  0,
  {
    min: 0,
    isInteger: true,
  },
);

export const SMSHighRiskCostInCents: number = parseNumberEnvVar(
  "SMS_HIGH_RISK_COST_IN_CENTS",
  0,
  {
    min: 0,
    isInteger: true,
  },
);

export interface MetaWhatsAppConfig {
  accessToken: string;
  phoneNumberId: string;
  businessAccountId?: string | undefined;
  appId?: string | undefined;
  appSecret?: string | undefined;
  apiVersion?: string | undefined;
}

type GetMetaWhatsAppConfigFunction = () => Promise<MetaWhatsAppConfig>;

export const getMetaWhatsAppConfig: GetMetaWhatsAppConfigFunction =
  async (): Promise<MetaWhatsAppConfig> => {
    const globalConfig: GlobalConfig | null = await readGlobalConfigRow({
      metaWhatsAppAccessToken: true,
      metaWhatsAppPhoneNumberId: true,
      metaWhatsAppBusinessAccountId: true,
      metaWhatsAppAppId: true,
      metaWhatsAppAppSecret: true,
    });

    if (!globalConfig) {
      throw new BadDataException("Global Config not found");
    }

    const accessToken: string | undefined =
      globalConfig.metaWhatsAppAccessToken?.trim();
    const phoneNumberId: string | undefined =
      globalConfig.metaWhatsAppPhoneNumberId?.trim();

    if (!accessToken) {
      throw new BadDataException(
        "Meta WhatsApp access token not configured. Please set it in the Admin Dashboard: " +
          AdminDashboardClientURL.toString(),
      );
    }

    if (!phoneNumberId) {
      throw new BadDataException(
        "Meta WhatsApp phone number ID not configured. Please set it in the Admin Dashboard: " +
          AdminDashboardClientURL.toString(),
      );
    }

    const businessAccountId: string | undefined =
      globalConfig.metaWhatsAppBusinessAccountId?.trim() || undefined;
    const appId: string | undefined =
      globalConfig.metaWhatsAppAppId?.trim() || undefined;
    const appSecret: string | undefined =
      globalConfig.metaWhatsAppAppSecret?.trim() || undefined;
    const apiVersion: string = DEFAULT_META_WHATSAPP_API_VERSION;

    return {
      accessToken,
      phoneNumberId,
      businessAccountId,
      appId,
      appSecret,
      apiVersion,
    };
  };

export const WhatsAppTextDefaultCostInCents: number = parseNumberEnvVar(
  "WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS",
  0,
  {
    min: 0,
    isInteger: true,
  },
);

export interface TelegramConfig {
  botToken: string;
  botUsername?: string | undefined;
  webhookSecretToken?: string | undefined;
}

type GetTelegramConfigFunction = () => Promise<TelegramConfig>;

export const getTelegramConfig: GetTelegramConfigFunction =
  async (): Promise<TelegramConfig> => {
    const globalConfig: GlobalConfig | null = await readGlobalConfigRow({
      telegramBotToken: true,
      telegramBotUsername: true,
      telegramWebhookSecretToken: true,
    });

    if (!globalConfig) {
      throw new BadDataException("Global Config not found");
    }

    const botToken: string | undefined = globalConfig.telegramBotToken?.trim();

    if (!botToken) {
      throw new BadDataException(
        "Telegram bot token not configured. Please set it in the Admin Dashboard: " +
          AdminDashboardClientURL.toString(),
      );
    }

    return {
      botToken,
      botUsername: globalConfig.telegramBotUsername?.trim() || undefined,
      webhookSecretToken:
        globalConfig.telegramWebhookSecretToken?.trim() || undefined,
    };
  };

export const TelegramTextDefaultCostInCents: number = parseNumberEnvVar(
  "TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS",
  0,
  {
    min: 0,
    isInteger: true,
  },
);

export const CallHighRiskCostInCentsPerMinute: number = parseNumberEnvVar(
  "CALL_HIGH_RISK_COST_IN_CENTS_PER_MINUTE",
  0,
  {
    min: 0,
    isInteger: true,
  },
);

export const CallDefaultCostInCentsPerMinute: number = parseNumberEnvVar(
  "CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE",
  0,
  {
    min: 0,
    isInteger: true,
  },
);

// Call provider type
export const CallProvider: string = process.env["CALL_PROVIDER"] || "twilio";
